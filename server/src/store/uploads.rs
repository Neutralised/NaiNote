//! PostgreSQL resumable upload state machine, `3 x 2` part lease matrix,
//! whole-session staging/attempt object cleanup with `recheck_until` late-write protection,
//! post-lock `clock_timestamp()` evaluation, and leased background worker coordination.

use chrono::{DateTime, Duration, Utc};
use serde_json::Value as JsonValue;
use shared_core::{AssetHash, Uuid, VerifiedAssetMeta};
use sqlx::{Postgres, Transaction};

use crate::error::{ApiError, ApiResult};
use crate::store::{
    AcquirePartLeaseParams, AssetDescriptor, ClaimedUploadTask, CompleteUploadOutcome,
    ConfirmPartParams, CreateUploadOutcome, CreateUploadParams, DeletionKind, FrozenPart,
    PartLeaseOutcome, PgStore, UploadSessionView, database_time, enqueue_deletion_tx,
    enqueue_upload_staging_cleanup_tx, lock_user_exclusive, lock_user_shared, parse_hash_bytes,
    parse_media_type,
};

impl PgStore {
    pub async fn create_or_reuse_upload(
        &self,
        params: CreateUploadParams<'_>,
    ) -> ApiResult<CreateUploadOutcome> {
        let mut tx = self.pool.begin().await?;
        let mut quota = lock_user_exclusive(&mut tx, params.user_id).await?;

        // 1. Check already-registered durable asset.
        if let Some(existing_asset) =
            fetch_asset_descriptor_tx(&mut tx, params.user_id, params.hash).await?
        {
            if existing_asset.size != params.total_size
                || existing_asset.media_type != params.media_type
            {
                return Err(ApiError::InvalidData(
                    "declared size or mediaType conflicts with existing asset for this hash".into(),
                ));
            }
            sqlx::query(
                "UPDATE assets \
                 SET protected_until = GREATEST(protected_until, $3) \
                 WHERE user_id = $1 AND hash = $2",
            )
            .bind(params.user_id)
            .bind(params.hash.as_bytes().as_slice())
            .bind(params.protection_until)
            .execute(&mut *tx)
            .await?;

            tx.commit().await?;
            return Ok(CreateUploadOutcome::AlreadyReady(existing_asset));
        }

        // 2. Check active upload session for `(user_id, expected_hash)` using post-lock `clock_timestamp()`.
        type ActiveUploadRow = (
            Uuid,
            i64,
            String,
            i64,
            i32,
            String,
            String,
            Option<String>,
            DateTime<Utc>,
        );
        let active_row: Option<ActiveUploadRow> = sqlx::query_as(
            "SELECT id, total_size, media_type, part_size, part_count, status, \
                    staging_object_key, s3_upload_id, expires_at \
             FROM uploads \
             WHERE user_id = $1 \
               AND expected_hash = $2 \
               AND status IN ('uploading', 'completing', 'verifying') \
             FOR UPDATE",
        )
        .bind(params.user_id)
        .bind(params.hash.as_bytes().as_slice())
        .fetch_optional(&mut *tx)
        .await?;

        if let Some((
            existing_id,
            existing_total,
            existing_media_raw,
            existing_part_size,
            existing_part_count,
            existing_status,
            existing_staging_key,
            existing_s3_mpu,
            existing_expires,
        )) = active_row
        {
            if existing_expires <= database_time(&mut tx).await? {
                // Business deadline passed (even if previously `completing`/`verifying`):
                // expire stale session in-place, clear lease, release quota, and enqueue rechecked cleanup.
                sqlx::query("UPDATE users SET reserved_bytes = reserved_bytes - $2 WHERE id = $1")
                    .bind(params.user_id)
                    .bind(existing_total)
                    .execute(&mut *tx)
                    .await?;
                quota.reserved_bytes -= existing_total;

                sqlx::query(
                    "UPDATE uploads \
                     SET status = 'expired', lease_id = NULL, lease_until = NULL \
                     WHERE id = $1",
                )
                .bind(existing_id)
                .execute(&mut *tx)
                .await?;

                enqueue_upload_staging_cleanup_tx(
                    &mut tx,
                    existing_id,
                    params.user_id,
                    &existing_staging_key,
                    existing_s3_mpu.as_deref(),
                    Some(params.recheck_window_secs),
                )
                .await?;
            } else {
                let existing_media = parse_media_type(&existing_media_raw)?;
                if existing_total as u64 != params.total_size || existing_media != params.media_type
                {
                    return Err(ApiError::InvalidData(
                        "upload size or mediaType conflicts with active session for this hash"
                            .into(),
                    ));
                }
                let completed_parts = fetch_completed_parts_tx(&mut tx, existing_id).await?;
                tx.commit().await?;
                return Ok(CreateUploadOutcome::Session(UploadSessionView {
                    upload_id: existing_id,
                    expected_hash: params.hash,
                    total_size: existing_total as u64,
                    media_type: existing_media,
                    status: existing_status,
                    part_size: existing_part_size as u64,
                    part_count: existing_part_count as u32,
                    completed_parts,
                    expires_at: existing_expires,
                    asset: None,
                    error_code: None,
                    error_message: None,
                }));
            }
        }

        // 3. Enforce quota equation: `used_bytes + reserved_bytes + size <= quota_bytes`.
        let required_bytes = i64::try_from(params.total_size)
            .map_err(|_| ApiError::InvalidData("upload size overflow".into()))?;
        if quota
            .used_bytes
            .saturating_add(quota.reserved_bytes)
            .saturating_add(required_bytes)
            > quota.quota_bytes
        {
            return Err(ApiError::QuotaExceeded {
                quota_bytes: quota.quota_bytes,
                used_bytes: quota.used_bytes,
                reserved_bytes: quota.reserved_bytes,
                required_bytes,
            });
        }

        sqlx::query("UPDATE users SET reserved_bytes = reserved_bytes + $2 WHERE id = $1")
            .bind(params.user_id)
            .bind(required_bytes)
            .execute(&mut *tx)
            .await?;

        let upload_id = Uuid::now_v7();
        sqlx::query(
            "INSERT INTO uploads \
             (id, user_id, expected_hash, total_size, media_type, part_size, part_count, \
              status, staging_object_key, expires_at, created_at) \
             VALUES ($1, $2, $3, $4, $5, $6, $7, 'uploading', $8, $9, $10)",
        )
        .bind(upload_id)
        .bind(params.user_id)
        .bind(params.hash.as_bytes().as_slice())
        .bind(required_bytes)
        .bind(params.media_type.as_str())
        .bind(params.part_size as i64)
        .bind(params.part_count as i32)
        .bind(params.staging_object_key)
        .bind(params.expires_at)
        .bind(params.now)
        .execute(&mut *tx)
        .await?;

        tx.commit().await?;
        Ok(CreateUploadOutcome::Session(UploadSessionView {
            upload_id,
            expected_hash: params.hash,
            total_size: params.total_size,
            media_type: params.media_type,
            status: "uploading".into(),
            part_size: params.part_size,
            part_count: params.part_count,
            completed_parts: Vec::new(),
            expires_at: params.expires_at,
            asset: None,
            error_code: None,
            error_message: None,
        }))
    }

    pub async fn get_upload_session(
        &self,
        user_id: Uuid,
        upload_id: Uuid,
    ) -> ApiResult<Option<UploadSessionView>> {
        let mut tx = self.pool.begin().await?;
        type SessionViewRow = (
            Vec<u8>,
            i64,
            String,
            i64,
            i32,
            String,
            DateTime<Utc>,
            Option<String>,
            Option<String>,
        );
        let row: Option<SessionViewRow> = sqlx::query_as(
            "SELECT expected_hash, total_size, media_type, part_size, part_count, status, \
                    expires_at, error_code, error_message \
             FROM uploads \
             WHERE id = $1 AND user_id = $2",
        )
        .bind(upload_id)
        .bind(user_id)
        .fetch_optional(&mut *tx)
        .await?;

        let Some((
            hash_bytes,
            total_size,
            media_raw,
            part_size,
            part_count,
            status,
            expires_at,
            error_code,
            error_message,
        )) = row
        else {
            return Ok(None);
        };

        let expected_hash = parse_hash_bytes(&hash_bytes)?;
        let media_type = parse_media_type(&media_raw)?;
        let completed_parts = fetch_completed_parts_tx(&mut tx, upload_id).await?;
        let asset = if status == "ready" {
            fetch_asset_descriptor_tx(&mut tx, user_id, expected_hash).await?
        } else {
            None
        };

        Ok(Some(UploadSessionView {
            upload_id,
            expected_hash,
            total_size: total_size as u64,
            media_type,
            status,
            part_size: part_size as u64,
            part_count: part_count as u32,
            completed_parts,
            expires_at,
            asset,
            error_code,
            error_message,
        }))
    }

    pub async fn acquire_part_lease(
        &self,
        params: AcquirePartLeaseParams<'_>,
    ) -> ApiResult<PartLeaseOutcome> {
        let mut tx = self.pool.begin().await?;
        lock_user_shared(&mut tx, params.user_id).await?;

        type UploadLeaseRow = (String, String, Option<String>, i32, String, DateTime<Utc>);
        let up_row: Option<UploadLeaseRow> = sqlx::query_as(
            "SELECT status, staging_object_key, s3_upload_id, part_count, media_type, \
                    expires_at \
             FROM uploads \
             WHERE id = $1 AND user_id = $2 \
             FOR UPDATE",
        )
        .bind(params.upload_id)
        .bind(params.user_id)
        .fetch_optional(&mut *tx)
        .await?;

        let Some((status, staging_object_key, s3_upload_id, part_count, media_raw, expires_at)) =
            up_row
        else {
            return Err(ApiError::NotFound);
        };
        if status != "uploading" {
            return Err(ApiError::UploadStateChanged);
        }
        let media_type = parse_media_type(&media_raw)?;

        type PartStateRow = (Vec<u8>, String, Option<DateTime<Utc>>, Option<String>);
        let part_row: Option<PartStateRow> = sqlx::query_as(
            "SELECT sha256, status, lease_until, attempt_object_key \
             FROM upload_parts \
             WHERE upload_id = $1 AND part_number = $2 \
             FOR UPDATE",
        )
        .bind(params.upload_id)
        .bind(params.part_number as i32)
        .fetch_optional(&mut *tx)
        .await?;

        let db_now = database_time(&mut tx).await?;
        if expires_at <= db_now {
            return Err(ApiError::UploadStateChanged);
        }
        let lease_secs_f64 = params.lease_secs.max(1) as f64;

        match part_row {
            None => {
                sqlx::query(
                    "INSERT INTO upload_parts \
                     (upload_id, part_number, expected_length, sha256, status, lease_id, lease_until, etag, attempt_object_key) \
                     VALUES ($1, $2, $3, $4, 'writing', $5, clock_timestamp() + make_interval(secs => $6), NULL, $7)",
                )
                .bind(params.upload_id)
                .bind(params.part_number as i32)
                .bind(params.expected_len as i64)
                .bind(params.measured_sha256.as_bytes().as_slice())
                .bind(params.lease_id)
                .bind(lease_secs_f64)
                .bind(params.single_part_attempt_key)
                .execute(&mut *tx)
                .await?;
            }
            Some((existing_sha_bytes, existing_status, existing_lease_until, old_attempt_key)) => {
                let existing_sha = parse_hash_bytes(&existing_sha_bytes)?;
                let same_digest = existing_sha == params.measured_sha256;

                if existing_status == "confirmed" {
                    if same_digest {
                        return Ok(PartLeaseOutcome::AlreadyConfirmed);
                    }
                    return Err(ApiError::PartConflict);
                }

                // `existing_status == "writing"` — evaluate lease against post-lock `clock_timestamp()`.
                if existing_lease_until.is_some_and(|until| until > db_now) {
                    if same_digest {
                        return Err(ApiError::PartInProgress);
                    }
                    return Err(ApiError::PartConflict);
                }

                // Expired writing lease: take over and enqueue rechecked deletion for any abandoned attempt key!
                if let Some(old_key) = old_attempt_key
                    && Some(old_key.as_str()) != params.single_part_attempt_key
                {
                    enqueue_deletion_tx(
                        &mut tx,
                        params.user_id,
                        &old_key,
                        DeletionKind::DeleteObject,
                        None,
                        Some(params.upload_id),
                        Some(params.recheck_window_secs),
                    )
                    .await?;
                }

                sqlx::query(
                    "UPDATE upload_parts \
                     SET expected_length = $3, \
                         sha256 = $4, \
                         status = 'writing', \
                         lease_id = $5, \
                         lease_until = clock_timestamp() + make_interval(secs => $6), \
                         etag = NULL, \
                         attempt_object_key = $7 \
                     WHERE upload_id = $1 AND part_number = $2",
                )
                .bind(params.upload_id)
                .bind(params.part_number as i32)
                .bind(params.expected_len as i64)
                .bind(params.measured_sha256.as_bytes().as_slice())
                .bind(params.lease_id)
                .bind(lease_secs_f64)
                .bind(params.single_part_attempt_key)
                .execute(&mut *tx)
                .await?;
            }
        }

        tx.commit().await?;
        Ok(PartLeaseOutcome::Acquired {
            staging_object_key,
            s3_upload_id,
            part_count: part_count as u32,
            media_type,
        })
    }

    pub async fn ensure_multipart_upload_id(
        &self,
        user_id: Uuid,
        upload_id: Uuid,
        candidate_s3_upload_id: &str,
    ) -> ApiResult<String> {
        let mut tx = self.pool.begin().await?;
        lock_user_shared(&mut tx, user_id).await?;

        type EnsureMpuRow = (String, Option<String>, DateTime<Utc>);
        let row: Option<EnsureMpuRow> = sqlx::query_as(
            "SELECT status, s3_upload_id, expires_at \
             FROM uploads \
             WHERE id = $1 AND user_id = $2 \
             FOR UPDATE",
        )
        .bind(upload_id)
        .bind(user_id)
        .fetch_optional(&mut *tx)
        .await?;

        let Some((status, existing_mpu, expires_at)) = row else {
            return Err(ApiError::NotFound);
        };
        if status != "uploading" || expires_at <= database_time(&mut tx).await? {
            return Err(ApiError::UploadStateChanged);
        }

        if let Some(chosen) = existing_mpu {
            return Ok(chosen);
        }

        sqlx::query("UPDATE uploads SET s3_upload_id = $2 WHERE id = $1")
            .bind(upload_id)
            .bind(candidate_s3_upload_id)
            .execute(&mut *tx)
            .await?;

        tx.commit().await?;
        Ok(candidate_s3_upload_id.to_owned())
    }

    pub async fn confirm_part_write(&self, params: ConfirmPartParams<'_>) -> ApiResult<()> {
        let mut tx = self.pool.begin().await?;
        lock_user_shared(&mut tx, params.user_id).await?;

        let up_row: Option<(String, String, DateTime<Utc>)> = sqlx::query_as(
            "SELECT status, staging_object_key, expires_at \
             FROM uploads \
             WHERE id = $1 AND user_id = $2 \
             FOR UPDATE",
        )
        .bind(params.upload_id)
        .bind(params.user_id)
        .fetch_optional(&mut *tx)
        .await?;

        let Some((up_status, current_staging_key, expires_at)) = up_row else {
            return Err(ApiError::NotFound);
        };

        type ConfirmPartRow = (String, Option<Uuid>, Option<DateTime<Utc>>);
        let part_row: Option<ConfirmPartRow> = sqlx::query_as(
            "SELECT status, lease_id, lease_until \
                 FROM upload_parts \
                 WHERE upload_id = $1 AND part_number = $2 \
                 FOR UPDATE",
        )
        .bind(params.upload_id)
        .bind(params.part_number as i32)
        .fetch_optional(&mut *tx)
        .await?;

        let db_now = database_time(&mut tx).await?;
        let lease_valid = matches!(
            part_row,
            Some((ref st, Some(lid), Some(until)))
                if st == "writing" && lid == params.lease_id && until > db_now
        );

        if up_status != "uploading" || expires_at <= db_now || !lease_valid {
            if let Some(late_key) = params.single_part_attempt_key
                && late_key != current_staging_key
            {
                enqueue_deletion_tx(
                    &mut tx,
                    params.user_id,
                    late_key,
                    DeletionKind::DeleteObject,
                    None,
                    Some(params.upload_id),
                    Some(params.recheck_window_secs),
                )
                .await?;
                tx.commit().await?;
            }
            return Err(ApiError::UploadStateChanged);
        }

        sqlx::query(
            "UPDATE upload_parts \
             SET status = 'confirmed', etag = $3, lease_id = NULL, lease_until = NULL \
             WHERE upload_id = $1 AND part_number = $2",
        )
        .bind(params.upload_id)
        .bind(params.part_number as i32)
        .bind(params.etag)
        .execute(&mut *tx)
        .await?;

        if let Some(attempt_key) = params.single_part_attempt_key {
            if current_staging_key != attempt_key {
                enqueue_deletion_tx(
                    &mut tx,
                    params.user_id,
                    &current_staging_key,
                    DeletionKind::DeleteObject,
                    None,
                    Some(params.upload_id),
                    Some(params.recheck_window_secs),
                )
                .await?;
            }
            sqlx::query("UPDATE uploads SET staging_object_key = $2 WHERE id = $1")
                .bind(params.upload_id)
                .bind(attempt_key)
                .execute(&mut *tx)
                .await?;
        }

        tx.commit().await?;
        Ok(())
    }

    pub async fn record_late_upload_cleanup(
        &self,
        user_id: Uuid,
        upload_id: Uuid,
        object_key: &str,
        kind: DeletionKind,
        s3_upload_id: Option<&str>,
        recheck_window_secs: i64,
    ) -> ApiResult<()> {
        let mut tx = self.pool.begin().await?;
        enqueue_deletion_tx(
            &mut tx,
            user_id,
            object_key,
            kind,
            s3_upload_id,
            Some(upload_id),
            Some(recheck_window_secs),
        )
        .await?;
        tx.commit().await?;
        Ok(())
    }

    pub async fn begin_complete_upload(
        &self,
        user_id: Uuid,
        upload_id: Uuid,
        protection_secs: i64,
        recheck_window_secs: i64,
    ) -> ApiResult<CompleteUploadOutcome> {
        let mut tx = self.pool.begin().await?;
        lock_user_exclusive(&mut tx, user_id).await?;

        type BeginCompleteRow = (
            Vec<u8>,
            i64,
            String,
            i64,
            i32,
            String,
            String,
            Option<String>,
            DateTime<Utc>,
        );
        let row: Option<BeginCompleteRow> = sqlx::query_as(
            "SELECT expected_hash, total_size, media_type, part_size, part_count, status, \
                    staging_object_key, s3_upload_id, expires_at \
             FROM uploads \
             WHERE id = $1 AND user_id = $2 \
             FOR UPDATE",
        )
        .bind(upload_id)
        .bind(user_id)
        .fetch_optional(&mut *tx)
        .await?;

        let Some((
            hash_bytes,
            total_size,
            media_raw,
            part_size,
            part_count,
            status,
            staging_object_key,
            s3_upload_id,
            expires_at,
        )) = row
        else {
            return Err(ApiError::NotFound);
        };

        let expected_hash = parse_hash_bytes(&hash_bytes)?;
        let media_type = parse_media_type(&media_raw)?;

        if status == "ready" {
            let desc = fetch_asset_descriptor_tx(&mut tx, user_id, expected_hash)
                .await?
                .ok_or(ApiError::UploadStateChanged)?;
            return Ok(CompleteUploadOutcome::Ready(desc));
        }

        let db_now = database_time(&mut tx).await?;
        if expires_at <= db_now {
            return Err(ApiError::UploadStateChanged);
        }

        if status == "completing" || status == "verifying" {
            let completed_parts = fetch_completed_parts_tx(&mut tx, upload_id).await?;
            return Ok(CompleteUploadOutcome::Processing(UploadSessionView {
                upload_id,
                expected_hash,
                total_size: total_size as u64,
                media_type,
                status,
                part_size: part_size as u64,
                part_count: part_count as u32,
                completed_parts,
                expires_at,
                asset: None,
                error_code: None,
                error_message: None,
            }));
        }

        if status != "uploading" {
            return Err(ApiError::UploadStateChanged);
        }

        let part_rows: Vec<(i32, String, Option<String>)> = sqlx::query_as(
            "SELECT part_number, status, etag \
             FROM upload_parts \
             WHERE upload_id = $1 \
             ORDER BY part_number ASC",
        )
        .bind(upload_id)
        .fetch_all(&mut *tx)
        .await?;

        let mut confirmed_etags = std::collections::BTreeMap::new();
        for (pnum, pstatus, petag) in part_rows {
            if pstatus == "confirmed"
                && let Some(etag) = petag
            {
                confirmed_etags.insert(pnum as u32, etag);
            }
        }

        let mut missing = Vec::new();
        for expected_part in 1..=(part_count as u32) {
            if !confirmed_etags.contains_key(&expected_part) {
                missing.push(expected_part);
            }
        }
        if !missing.is_empty() {
            return Err(ApiError::MissingParts(missing));
        }

        // If another upload already registered `(user_id, expected_hash)`, settle right away!
        if let Some(existing_asset) =
            fetch_asset_descriptor_tx(&mut tx, user_id, expected_hash).await?
        {
            let protection_until = db_now + Duration::seconds(protection_secs.max(0));
            sqlx::query(
                "UPDATE assets \
                 SET protected_until = GREATEST(protected_until, $3) \
                 WHERE user_id = $1 AND hash = $2",
            )
            .bind(user_id)
            .bind(expected_hash.as_bytes().as_slice())
            .bind(protection_until)
            .execute(&mut *tx)
            .await?;

            sqlx::query("UPDATE users SET reserved_bytes = reserved_bytes - $2 WHERE id = $1")
                .bind(user_id)
                .bind(total_size)
                .execute(&mut *tx)
                .await?;

            sqlx::query(
                "UPDATE uploads SET status = 'ready', lease_id = NULL, lease_until = NULL WHERE id = $1",
            )
            .bind(upload_id)
            .execute(&mut *tx)
            .await?;

            enqueue_upload_staging_cleanup_tx(
                &mut tx,
                upload_id,
                user_id,
                &staging_object_key,
                s3_upload_id.as_deref(),
                Some(recheck_window_secs),
            )
            .await?;

            tx.commit().await?;
            return Ok(CompleteUploadOutcome::Ready(existing_asset));
        }

        let frozen_parts: Vec<FrozenPart> = confirmed_etags
            .iter()
            .map(|(&part_number, etag)| FrozenPart {
                part_number,
                etag: etag.clone(),
            })
            .collect();
        let frozen_json =
            serde_json::to_value(&frozen_parts).map_err(|e| ApiError::Internal(e.to_string()))?;

        let next_status = if part_count == 1 {
            "verifying"
        } else {
            "completing"
        };

        sqlx::query(
            "UPDATE uploads \
             SET status = $2, \
                 frozen_parts = $3, \
                 attempt_count = 0, \
                 next_attempt_at = clock_timestamp(), \
                 lease_id = NULL, \
                 lease_until = NULL \
             WHERE id = $1",
        )
        .bind(upload_id)
        .bind(next_status)
        .bind(&frozen_json)
        .execute(&mut *tx)
        .await?;

        let completed_parts: Vec<u32> = confirmed_etags.keys().copied().collect();
        tx.commit().await?;

        Ok(CompleteUploadOutcome::Processing(UploadSessionView {
            upload_id,
            expected_hash,
            total_size: total_size as u64,
            media_type,
            status: next_status.into(),
            part_size: part_size as u64,
            part_count: part_count as u32,
            completed_parts,
            expires_at,
            asset: None,
            error_code: None,
            error_message: None,
        }))
    }

    pub async fn cancel_upload(
        &self,
        user_id: Uuid,
        upload_id: Uuid,
        recheck_window_secs: i64,
    ) -> ApiResult<()> {
        let mut tx = self.pool.begin().await?;
        lock_user_exclusive(&mut tx, user_id).await?;

        let row: Option<(i64, String, String, Option<String>)> = sqlx::query_as(
            "SELECT total_size, status, staging_object_key, s3_upload_id \
             FROM uploads \
             WHERE id = $1 AND user_id = $2 \
             FOR UPDATE",
        )
        .bind(upload_id)
        .bind(user_id)
        .fetch_optional(&mut *tx)
        .await?;

        let Some((total_size, status, staging_object_key, s3_upload_id)) = row else {
            return Err(ApiError::NotFound);
        };
        if status == "cancelled" {
            return Ok(());
        }
        // All three active session states (`uploading`, `completing`, `verifying`) can be cancelled
        // (`docs/server_storage_format.md` §从预留配额到原件就绪).
        if !matches!(status.as_str(), "uploading" | "completing" | "verifying") {
            return Err(ApiError::UploadStateChanged);
        }

        sqlx::query("UPDATE users SET reserved_bytes = reserved_bytes - $2 WHERE id = $1")
            .bind(user_id)
            .bind(total_size)
            .execute(&mut *tx)
            .await?;

        sqlx::query(
            "UPDATE uploads \
             SET status = 'cancelled', lease_id = NULL, lease_until = NULL \
             WHERE id = $1",
        )
        .bind(upload_id)
        .execute(&mut *tx)
        .await?;

        enqueue_upload_staging_cleanup_tx(
            &mut tx,
            upload_id,
            user_id,
            &staging_object_key,
            s3_upload_id.as_deref(),
            Some(recheck_window_secs),
        )
        .await?;

        tx.commit().await?;
        Ok(())
    }

    // ---------------- Background Worker Lease Coordination ----------------

    pub async fn claim_upload_task(
        &self,
        lease_id: Uuid,
        lease_secs: i64,
    ) -> ApiResult<Option<ClaimedUploadTask>> {
        let lease_secs_f64 = lease_secs.max(1) as f64;
        let mut tx = self.pool.begin().await?;

        type ClaimUploadRow = (
            Uuid,
            Uuid,
            Vec<u8>,
            i64,
            String,
            i32,
            String,
            String,
            Option<String>,
            Option<JsonValue>,
            i32,
        );
        let row: Option<ClaimUploadRow> = sqlx::query_as(
            "SELECT id, user_id, expected_hash, total_size, media_type, part_count, status, \
                    staging_object_key, s3_upload_id, frozen_parts, attempt_count \
             FROM uploads \
             WHERE status IN ('completing', 'verifying') \
               AND expires_at > clock_timestamp() \
               AND next_attempt_at <= clock_timestamp() \
               AND (lease_until IS NULL OR lease_until <= clock_timestamp()) \
             ORDER BY next_attempt_at ASC \
             LIMIT 1 \
             FOR UPDATE SKIP LOCKED",
        )
        .fetch_optional(&mut *tx)
        .await?;

        let Some((
            upload_id,
            user_id,
            hash_bytes,
            total_size,
            media_raw,
            part_count,
            status,
            staging_object_key,
            s3_upload_id,
            frozen_json,
            prev_attempts,
        )) = row
        else {
            return Ok(None);
        };

        let attempt_count = prev_attempts + 1;
        let claim = sqlx::query(
            "UPDATE uploads \
             SET lease_id = $2, \
                 lease_until = clock_timestamp() + make_interval(secs => $3), \
                 attempt_count = $4 \
             WHERE id = $1 AND expires_at > clock_timestamp()",
        )
        .bind(upload_id)
        .bind(lease_id)
        .bind(lease_secs_f64)
        .bind(attempt_count)
        .execute(&mut *tx)
        .await?;
        if claim.rows_affected() == 0 {
            return Ok(None);
        }

        tx.commit().await?;

        let frozen_parts: Vec<FrozenPart> = match frozen_json {
            Some(val) => serde_json::from_value(val)
                .map_err(|e| ApiError::Internal(format!("corrupt frozen_parts JSON: {e}")))?,
            None => Vec::new(),
        };

        Ok(Some(ClaimedUploadTask {
            upload_id,
            user_id,
            expected_hash: parse_hash_bytes(&hash_bytes)?,
            total_size: total_size as u64,
            media_type: parse_media_type(&media_raw)?,
            part_count: part_count as u32,
            status,
            staging_object_key,
            s3_upload_id,
            frozen_parts,
            lease_id,
            attempt_count,
        }))
    }

    async fn lock_worker_lease(
        &self,
        upload_id: Uuid,
        lease_id: Uuid,
    ) -> ApiResult<Transaction<'static, Postgres>> {
        let mut tx = self.pool.begin().await?;
        sqlx::query("SELECT id FROM uploads WHERE id = $1 AND lease_id = $2 FOR UPDATE")
            .bind(upload_id)
            .bind(lease_id)
            .execute(&mut *tx)
            .await?;
        Ok(tx)
    }

    pub async fn advance_upload_to_verifying(
        &self,
        upload_id: Uuid,
        lease_id: Uuid,
        lease_secs: i64,
    ) -> ApiResult<bool> {
        let lease_secs_f64 = lease_secs.max(1) as f64;
        let mut tx = self.lock_worker_lease(upload_id, lease_id).await?;
        let res = sqlx::query(
            "UPDATE uploads \
             SET status = 'verifying', \
                 s3_upload_id = NULL, \
                 attempt_count = 1, \
                 lease_until = clock_timestamp() + make_interval(secs => $3) \
             WHERE id = $1 \
               AND status = 'completing' \
               AND lease_id = $2 \
               AND lease_until > clock_timestamp() \
               AND expires_at > clock_timestamp()",
        )
        .bind(upload_id)
        .bind(lease_id)
        .bind(lease_secs_f64)
        .execute(&mut *tx)
        .await?;
        tx.commit().await?;
        Ok(res.rows_affected() == 1)
    }

    pub async fn renew_upload_lease(
        &self,
        upload_id: Uuid,
        lease_id: Uuid,
        lease_secs: i64,
    ) -> ApiResult<bool> {
        let lease_secs_f64 = lease_secs.max(1) as f64;
        let mut tx = self.lock_worker_lease(upload_id, lease_id).await?;
        let res = sqlx::query(
            "UPDATE uploads \
             SET lease_until = clock_timestamp() + make_interval(secs => $3) \
             WHERE id = $1 \
               AND status IN ('completing', 'verifying') \
               AND lease_id = $2 \
               AND lease_until > clock_timestamp() \
               AND expires_at > clock_timestamp()",
        )
        .bind(upload_id)
        .bind(lease_id)
        .bind(lease_secs_f64)
        .execute(&mut *tx)
        .await?;
        tx.commit().await?;
        Ok(res.rows_affected() == 1)
    }

    pub async fn reschedule_upload_task(
        &self,
        upload_id: Uuid,
        lease_id: Uuid,
        delay_secs: i64,
        error: &str,
    ) -> ApiResult<bool> {
        let delay_f64 = delay_secs.max(1) as f64;
        let mut tx = self.lock_worker_lease(upload_id, lease_id).await?;
        let res = sqlx::query(
            "UPDATE uploads \
             SET lease_id = NULL, \
                 lease_until = NULL, \
                 next_attempt_at = clock_timestamp() + make_interval(secs => $3), \
                 error_message = $4 \
             WHERE id = $1 \
               AND status IN ('completing', 'verifying') \
               AND lease_id = $2 \
               AND lease_until > clock_timestamp() \
               AND expires_at > clock_timestamp()",
        )
        .bind(upload_id)
        .bind(lease_id)
        .bind(delay_f64)
        .bind(error)
        .execute(&mut *tx)
        .await?;
        tx.commit().await?;
        Ok(res.rows_affected() == 1)
    }

    pub async fn fail_upload_task(
        &self,
        user_id: Uuid,
        upload_id: Uuid,
        lease_id: Uuid,
        error_code: &str,
        error_message: &str,
        recheck_window_secs: i64,
    ) -> ApiResult<bool> {
        let mut tx = self.pool.begin().await?;
        lock_user_exclusive(&mut tx, user_id).await?;

        type FailUploadRow = (
            i64,
            String,
            String,
            Option<String>,
            Option<Uuid>,
            Option<DateTime<Utc>>,
            DateTime<Utc>,
        );
        let row: Option<FailUploadRow> = sqlx::query_as(
            "SELECT total_size, status, staging_object_key, s3_upload_id, lease_id, lease_until, \
                    expires_at \
             FROM uploads \
             WHERE id = $1 AND user_id = $2 \
             FOR UPDATE",
        )
        .bind(upload_id)
        .bind(user_id)
        .fetch_optional(&mut *tx)
        .await?;

        let Some((
            total_size,
            status,
            staging_object_key,
            s3_upload_id,
            cur_lease,
            cur_until,
            expires_at,
        )) = row
        else {
            return Ok(false);
        };

        let db_now = database_time(&mut tx).await?;
        let holds_lease = (status == "completing" || status == "verifying")
            && cur_lease == Some(lease_id)
            && cur_until.is_some_and(|u| u > db_now)
            && expires_at > db_now;
        if !holds_lease {
            return Ok(false);
        }

        sqlx::query("UPDATE users SET reserved_bytes = reserved_bytes - $2 WHERE id = $1")
            .bind(user_id)
            .bind(total_size)
            .execute(&mut *tx)
            .await?;

        sqlx::query(
            "UPDATE uploads \
             SET status = 'failed', \
                 error_code = $2, \
                 error_message = $3, \
                 lease_id = NULL, \
                 lease_until = NULL \
             WHERE id = $1",
        )
        .bind(upload_id)
        .bind(error_code)
        .bind(error_message)
        .execute(&mut *tx)
        .await?;

        enqueue_upload_staging_cleanup_tx(
            &mut tx,
            upload_id,
            user_id,
            &staging_object_key,
            s3_upload_id.as_deref(),
            Some(recheck_window_secs),
        )
        .await?;

        tx.commit().await?;
        Ok(true)
    }

    pub async fn publish_verified_upload(
        &self,
        user_id: Uuid,
        upload_id: Uuid,
        lease_id: Uuid,
        meta: &VerifiedAssetMeta,
        protection_secs: i64,
        recheck_window_secs: i64,
    ) -> ApiResult<bool> {
        let mut tx = self.pool.begin().await?;
        lock_user_exclusive(&mut tx, user_id).await?;

        type PublishUploadRow = (
            Vec<u8>,
            i64,
            String,
            String,
            Option<String>,
            Option<Uuid>,
            Option<DateTime<Utc>>,
            DateTime<Utc>,
        );
        let row: Option<PublishUploadRow> = sqlx::query_as(
            "SELECT expected_hash, total_size, status, staging_object_key, s3_upload_id, \
                    lease_id, lease_until, expires_at \
             FROM uploads \
             WHERE id = $1 AND user_id = $2 \
             FOR UPDATE",
        )
        .bind(upload_id)
        .bind(user_id)
        .fetch_optional(&mut *tx)
        .await?;

        let Some((
            hash_bytes,
            total_size,
            status,
            staging_object_key,
            s3_upload_id,
            cur_lease,
            cur_until,
            expires_at,
        )) = row
        else {
            return Ok(false);
        };

        let db_now = database_time(&mut tx).await?;
        let holds_lease = status == "verifying"
            && cur_lease == Some(lease_id)
            && cur_until.is_some_and(|u| u > db_now)
            && expires_at > db_now;
        if !holds_lease {
            return Ok(false);
        }

        let protected_until = db_now + Duration::seconds(protection_secs.max(0));
        let expected_hash = parse_hash_bytes(&hash_bytes)?;
        let existing_asset_key: Option<(String,)> = sqlx::query_as(
            "SELECT object_key FROM assets WHERE user_id = $1 AND hash = $2 FOR UPDATE",
        )
        .bind(user_id)
        .bind(expected_hash.as_bytes().as_slice())
        .fetch_optional(&mut *tx)
        .await?;

        if existing_asset_key.is_some() {
            sqlx::query(
                "UPDATE assets \
                 SET protected_until = GREATEST(protected_until, $3) \
                 WHERE user_id = $1 AND hash = $2",
            )
            .bind(user_id)
            .bind(expected_hash.as_bytes().as_slice())
            .bind(protected_until)
            .execute(&mut *tx)
            .await?;

            sqlx::query("UPDATE users SET reserved_bytes = reserved_bytes - $2 WHERE id = $1")
                .bind(user_id)
                .bind(total_size)
                .execute(&mut *tx)
                .await?;
        } else {
            let page_count = meta.page_count().map(|n| n as i32);
            let (width, height) = match meta.dimensions() {
                Some((w, h)) => (Some(w as i32), Some(h as i32)),
                None => (None, None),
            };

            sqlx::query(
                "INSERT INTO assets \
                 (user_id, hash, object_key, size_bytes, media_type, page_count, width, height, registered_at, protected_until) \
                 VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10)",
            )
            .bind(user_id)
            .bind(expected_hash.as_bytes().as_slice())
            .bind(&staging_object_key)
            .bind(total_size)
            .bind(meta.media_type().as_str())
            .bind(page_count)
            .bind(width)
            .bind(height)
            .bind(db_now)
            .bind(protected_until)
            .execute(&mut *tx)
            .await?;

            sqlx::query(
                "UPDATE users \
                 SET reserved_bytes = reserved_bytes - $2, \
                     used_bytes = used_bytes + $2 \
                 WHERE id = $1",
            )
            .bind(user_id)
            .bind(total_size)
            .execute(&mut *tx)
            .await?;
        }

        // Recheck the deadline at publication too. A late result rolls back quota
        // and catalog writes together, even if an asset lock caused another wait.
        let published = sqlx::query(
            "UPDATE uploads SET status = 'ready', error_code = NULL, error_message = NULL,
                    lease_id = NULL, lease_until = NULL
             WHERE id = $1 AND lease_id = $2 AND status = 'verifying'
               AND lease_until > clock_timestamp() AND expires_at > clock_timestamp()",
        )
        .bind(upload_id)
        .bind(lease_id)
        .execute(&mut *tx)
        .await?;
        if published.rows_affected() == 0 {
            return Ok(false);
        }
        enqueue_upload_staging_cleanup_tx(
            &mut tx,
            upload_id,
            user_id,
            &staging_object_key,
            s3_upload_id.as_deref(),
            Some(recheck_window_secs),
        )
        .await?;

        tx.commit().await?;
        Ok(true)
    }
}

pub(crate) async fn fetch_completed_parts_tx(
    tx: &mut Transaction<'_, Postgres>,
    upload_id: Uuid,
) -> ApiResult<Vec<u32>> {
    let rows: Vec<(i32,)> = sqlx::query_as(
        "SELECT part_number \
         FROM upload_parts \
         WHERE upload_id = $1 AND status = 'confirmed' \
         ORDER BY part_number ASC",
    )
    .bind(upload_id)
    .fetch_all(&mut **tx)
    .await?;
    Ok(rows.into_iter().map(|(n,)| n as u32).collect())
}

pub(crate) async fn fetch_asset_descriptor_tx(
    tx: &mut Transaction<'_, Postgres>,
    user_id: Uuid,
    hash: AssetHash,
) -> ApiResult<Option<AssetDescriptor>> {
    type AssetDescRow = (i64, String, Option<i32>, Option<i32>, Option<i32>);
    let row: Option<AssetDescRow> = sqlx::query_as(
        "SELECT size_bytes, media_type, page_count, width, height \
         FROM assets \
         WHERE user_id = $1 AND hash = $2",
    )
    .bind(user_id)
    .bind(hash.as_bytes().as_slice())
    .fetch_optional(&mut **tx)
    .await?;

    let Some((size_bytes, media_raw, page_count, width, height)) = row else {
        return Ok(None);
    };

    Ok(Some(AssetDescriptor {
        hash,
        size: size_bytes as u64,
        media_type: parse_media_type(&media_raw)?,
        page_count: page_count.map(|n| n as u32),
        width: width.map(|n| n as u32),
        height: height.map(|n| n as u32),
    }))
}
