//! PostgreSQL asset catalog, unused-asset discovery & release, transactional outbox
//! deletions (`storage_deletions`) with `recheck_until` late-write protection,
//! periodic TTL/session/upload/GC maintenance, and multipart liveness lookup.

use std::collections::BTreeMap;

use chrono::{DateTime, Duration, Utc};
use serde_json::Value as JsonValue;
use shared_core::{AssetHash, HiddenRef, Uuid};
use sqlx::{Postgres, Transaction};

use crate::error::{ApiError, ApiResult};
use crate::store::{
    AssetDescriptor, ClaimedDeletionTask, DeletionKind, DocHiddenRef, IdempotentCommit, PgStore,
    ReleaseAssetsParams, StoredAsset, UnusedAssetEntry, enqueue_deletion_tx,
    enqueue_upload_staging_cleanup_tx, lock_user_exclusive, lookup_idempotency_tx,
    map_hidden_refs_for_doc, parse_hash_bytes, parse_media_type, save_idempotency_tx,
};

impl PgStore {
    pub(crate) fn registered_objects(
        &self,
    ) -> impl futures_util::Stream<Item = Result<(String, i64), sqlx::Error>> + '_ {
        sqlx::query_as("SELECT object_key, size_bytes FROM assets").fetch(&self.pool)
    }

    pub async fn find_missing_assets(
        &self,
        user_id: Uuid,
        hashes: &[AssetHash],
    ) -> ApiResult<Vec<AssetHash>> {
        missing_assets(&self.pool, user_id, hashes).await
    }

    pub async fn get_asset(
        &self,
        user_id: Uuid,
        hash: AssetHash,
    ) -> ApiResult<Option<StoredAsset>> {
        type StoredAssetRow = (String, i64, String, Option<i32>, Option<i32>, Option<i32>);
        let row: Option<StoredAssetRow> = sqlx::query_as(
            "SELECT object_key, size_bytes, media_type, page_count, width, height \
             FROM assets \
             WHERE user_id = $1 AND hash = $2",
        )
        .bind(user_id)
        .bind(hash.as_bytes().as_slice())
        .fetch_optional(&self.pool)
        .await?;

        let Some((object_key, size_bytes, media_raw, page_count, width, height)) = row else {
            return Ok(None);
        };

        Ok(Some(StoredAsset {
            object_key,
            descriptor: AssetDescriptor {
                hash,
                size: size_bytes as u64,
                media_type: parse_media_type(&media_raw)?,
                page_count: page_count.map(|n| n as u32),
                width: width.map(|n| n as u32),
                height: height.map(|n| n as u32),
            },
        }))
    }

    pub async fn list_unused_assets(
        &self,
        user_id: Uuid,
        now: DateTime<Utc>,
    ) -> ApiResult<Vec<UnusedAssetEntry>> {
        let mut tx = self.pool.begin().await?;
        let map = compute_releasable_assets_tx(&mut tx, user_id, now).await?;
        Ok(map
            .into_iter()
            .map(|(hash, (size, _, hidden_refs))| UnusedAssetEntry {
                hash,
                size,
                hidden_refs,
            })
            .collect())
    }

    pub async fn release_unused_assets(
        &self,
        params: ReleaseAssetsParams<'_>,
    ) -> ApiResult<IdempotentCommit<()>> {
        let mut tx = self.pool.begin().await?;

        // Lock 1: Account exclusive lock serializes quota updates and concurrent `requestId` retries!
        lock_user_exclusive(&mut tx, params.user_id).await?;

        if let Some((status_code, body)) = lookup_idempotency_tx(
            &mut tx,
            params.user_id,
            params.request_id,
            "assets_release",
            params.request_hash,
            params.now,
        )
        .await?
        {
            return Ok(IdempotentCommit::Replay { status_code, body });
        }

        let releasable = compute_releasable_assets_tx(&mut tx, params.user_id, params.now).await?;

        let mut total_freed: i64 = 0;
        let mut keys_to_delete = Vec::with_capacity(params.confirmed.len());

        for (hash, expected_hidden) in params.confirmed {
            let Some((size, object_key, actual_hidden)) = releasable.get(hash) else {
                return Err(ApiError::VersionChanged);
            };
            if actual_hidden != expected_hidden {
                return Err(ApiError::VersionChanged);
            }
            total_freed += *size as i64;
            keys_to_delete.push((*hash, object_key.clone()));
        }

        for (hash, object_key) in keys_to_delete {
            sqlx::query("DELETE FROM assets WHERE user_id = $1 AND hash = $2")
                .bind(params.user_id)
                .bind(hash.as_bytes().as_slice())
                .execute(&mut *tx)
                .await?;

            enqueue_deletion_tx(
                &mut tx,
                params.user_id,
                &object_key,
                DeletionKind::DeleteObject,
                None,
                None,
                None,
            )
            .await?;
        }

        if total_freed > 0 {
            sqlx::query("UPDATE users SET used_bytes = used_bytes - $2 WHERE id = $1")
                .bind(params.user_id)
                .bind(total_freed)
                .execute(&mut *tx)
                .await?;
        }

        save_idempotency_tx(
            &mut tx,
            params.user_id,
            params.request_id,
            "assets_release",
            params.request_hash,
            200,
            params.response_template,
            params.idempotency_expires_at,
        )
        .await?;

        tx.commit().await?;
        Ok(IdempotentCommit::Executed(()))
    }

    // ---------------- Transactional Outbox Deletions ----------------

    pub async fn claim_deletion_task(
        &self,
        lease_id: Uuid,
        lease_secs: i64,
    ) -> ApiResult<Option<ClaimedDeletionTask>> {
        let lease_secs_f64 = lease_secs.max(1) as f64;
        let mut tx = self.pool.begin().await?;

        let row: Option<(Uuid, String, String, Option<String>, i32)> = sqlx::query_as(
            "SELECT id, object_key, kind, s3_upload_id, attempt_count \
             FROM storage_deletions \
             WHERE status = 'pending' \
               AND next_attempt_at <= clock_timestamp() \
               AND (lease_until IS NULL OR lease_until <= clock_timestamp()) \
             ORDER BY next_attempt_at ASC \
             LIMIT 1 \
             FOR UPDATE SKIP LOCKED",
        )
        .fetch_optional(&mut *tx)
        .await?;

        let Some((id, object_key, kind_raw, s3_upload_id, prev_attempts)) = row else {
            return Ok(None);
        };

        let attempt_count = prev_attempts + 1;
        sqlx::query(
            "UPDATE storage_deletions \
             SET lease_id = $2, \
                 lease_until = clock_timestamp() + make_interval(secs => $3), \
                 attempt_count = $4 \
             WHERE id = $1",
        )
        .bind(id)
        .bind(lease_id)
        .bind(lease_secs_f64)
        .bind(attempt_count)
        .execute(&mut *tx)
        .await?;

        tx.commit().await?;

        let kind = DeletionKind::parse(&kind_raw)
            .ok_or_else(|| ApiError::Internal(format!("unknown deletion kind: {kind_raw}")))?;

        Ok(Some(ClaimedDeletionTask {
            id,
            object_key,
            kind,
            s3_upload_id,
            lease_id,
            attempt_count,
        }))
    }

    /// Complete one physical deletion attempt. If `recheck_until` is set and still in the future
    /// (covering potential late in-flight S3 writes), keeps the task `pending` for re-verification
    /// up to `recheck_until`; otherwise marks `status = 'done'`.
    pub async fn complete_deletion_task(
        &self,
        id: Uuid,
        lease_id: Uuid,
        recheck_interval_secs: i64,
    ) -> ApiResult<bool> {
        let step_f64 = (recheck_interval_secs.max(1) as f64) * 0.5;
        let row: Option<(String,)> = sqlx::query_as(
            "UPDATE storage_deletions \
             SET status = CASE \
                     WHEN recheck_until IS NOT NULL AND clock_timestamp() < recheck_until THEN 'pending' \
                     ELSE 'done' \
                 END, \
                 attempt_count = CASE \
                     WHEN recheck_until IS NOT NULL AND clock_timestamp() < recheck_until THEN 0 \
                     ELSE attempt_count \
                 END, \
                 next_attempt_at = CASE \
                     WHEN recheck_until IS NOT NULL AND clock_timestamp() < recheck_until \
                     THEN LEAST(recheck_until, clock_timestamp() + make_interval(secs => $3)) \
                     ELSE next_attempt_at \
                 END, \
                 lease_id = NULL, \
                 lease_until = NULL \
             WHERE id = $1 AND lease_id = $2 \
             RETURNING status",
        )
        .bind(id)
        .bind(lease_id)
        .bind(step_f64)
        .fetch_optional(&self.pool)
        .await?;
        Ok(row.is_some_and(|(st,)| st == "pending"))
    }

    pub async fn reschedule_deletion_task(
        &self,
        id: Uuid,
        lease_id: Uuid,
        delay_secs: i64,
        error: &str,
    ) -> ApiResult<()> {
        let delay_f64 = delay_secs.max(1) as f64;
        sqlx::query(
            "UPDATE storage_deletions \
             SET lease_id = NULL, \
                 lease_until = NULL, \
                 next_attempt_at = clock_timestamp() + make_interval(secs => $3), \
                 last_error = $4 \
             WHERE id = $1 AND lease_id = $2",
        )
        .bind(id)
        .bind(lease_id)
        .bind(delay_f64)
        .bind(error)
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    // ---------------- Periodic Maintenance & Multipart Liveness ----------------

    pub async fn run_periodic_maintenance(
        &self,
        now: DateTime<Utc>,
        recheck_window_secs: i64,
    ) -> ApiResult<()> {
        // 1. Prune expired tokens, expired or revoked sessions (`docs/server_storage_format.md` §短期记录保留多久),
        //    expired idempotency records, and aged finished deletion records.
        sqlx::query("DELETE FROM access_tokens WHERE expires_at <= $1")
            .bind(now)
            .execute(&self.pool)
            .await?;

        sqlx::query("DELETE FROM sessions WHERE expires_at <= $1 OR revoked_at IS NOT NULL")
            .bind(now)
            .execute(&self.pool)
            .await?;

        sqlx::query("DELETE FROM idempotency_keys WHERE expires_at <= $1")
            .bind(now)
            .execute(&self.pool)
            .await?;

        sqlx::query(
            "DELETE FROM storage_deletions \
             WHERE status = 'done' AND created_at <= $1",
        )
        .bind(now - Duration::days(7))
        .execute(&self.pool)
        .await?;

        // 2. Expire ALL overdue upload sessions (`uploading`, `completing`, `verifying`) regardless
        //    of `lease_until`: business deadline strictly overrides task leases.
        let expired_candidates: Vec<(Uuid, Uuid)> = sqlx::query_as(
            "SELECT id, user_id \
             FROM uploads \
             WHERE status IN ('uploading', 'completing', 'verifying') \
               AND expires_at <= statement_timestamp()",
        )
        .fetch_all(&self.pool)
        .await?;

        for (upload_id, user_id) in expired_candidates {
            let mut tx = self.pool.begin().await?;
            lock_user_exclusive(&mut tx, user_id).await?;

            type ExpiringUploadRow = (i64, String, String, Option<String>, DateTime<Utc>);
            let row: Option<ExpiringUploadRow> = sqlx::query_as(
                "SELECT total_size, status, staging_object_key, s3_upload_id, expires_at \
                 FROM uploads \
                 WHERE id = $1 AND user_id = $2 \
                 FOR UPDATE",
            )
            .bind(upload_id)
            .bind(user_id)
            .fetch_optional(&mut *tx)
            .await?;

            if let Some((total_size, status, staging_key, s3_mpu, expires_at)) = row
                && matches!(status.as_str(), "uploading" | "completing" | "verifying")
                && expires_at <= super::database_time(&mut tx).await?
            {
                sqlx::query("UPDATE users SET reserved_bytes = reserved_bytes - $2 WHERE id = $1")
                    .bind(user_id)
                    .bind(total_size)
                    .execute(&mut *tx)
                    .await?;

                sqlx::query(
                    "UPDATE uploads \
                     SET status = 'expired', lease_id = NULL, lease_until = NULL \
                     WHERE id = $1",
                )
                .bind(upload_id)
                .execute(&mut *tx)
                .await?;

                enqueue_upload_staging_cleanup_tx(
                    &mut tx,
                    upload_id,
                    user_id,
                    &staging_key,
                    s3_mpu.as_deref(),
                    Some(recheck_window_secs),
                )
                .await?;
            }
            tx.commit().await?;
        }

        // 3. Release pins from timed-out exports before selecting GC candidates.
        self.expire_exports(recheck_window_secs).await?;

        // 4. Auto-GC assets past `protected_until` that have ZERO references (not even hidden_refs!).
        let gc_users: Vec<(Uuid,)> = sqlx::query_as(
            "SELECT DISTINCT a.user_id \
             FROM unpinned_assets a \
             WHERE a.protected_until <= $1 \
               AND NOT EXISTS ( \
                   SELECT 1 FROM asset_refs r \
                   JOIN replicas rep ON rep.id = r.replica_id \
                   WHERE rep.user_id = a.user_id AND rep.purged_at IS NULL AND r.hash = a.hash \
               )",
        )
        .bind(now)
        .fetch_all(&self.pool)
        .await?;

        for (user_id,) in gc_users {
            let mut tx = self.pool.begin().await?;
            lock_user_exclusive(&mut tx, user_id).await?;

            let victims: Vec<(Vec<u8>, String, i64)> = sqlx::query_as(
                "SELECT a.hash, a.object_key, a.size_bytes \
                 FROM unpinned_assets a \
                 WHERE a.user_id = $1 \
                   AND a.protected_until <= $2 \
                   AND NOT EXISTS ( \
                       SELECT 1 FROM asset_refs r \
                       JOIN replicas rep ON rep.id = r.replica_id \
                       WHERE rep.user_id = $1 AND rep.purged_at IS NULL AND r.hash = a.hash \
                   ) \
                 FOR UPDATE",
            )
            .bind(user_id)
            .bind(now)
            .fetch_all(&mut *tx)
            .await?;

            let mut freed: i64 = 0;
            for (hash_bytes, object_key, size_bytes) in victims {
                sqlx::query("DELETE FROM assets WHERE user_id = $1 AND hash = $2")
                    .bind(user_id)
                    .bind(&hash_bytes)
                    .execute(&mut *tx)
                    .await?;
                enqueue_deletion_tx(
                    &mut tx,
                    user_id,
                    &object_key,
                    DeletionKind::DeleteObject,
                    None,
                    None,
                    None,
                )
                .await?;
                freed += size_bytes;
            }
            if freed > 0 {
                sqlx::query("UPDATE users SET used_bytes = used_bytes - $2 WHERE id = $1")
                    .bind(user_id)
                    .bind(freed)
                    .execute(&mut *tx)
                    .await?;
            }
            tx.commit().await?;
        }

        Ok(())
    }

    /// Returns `true` if `(staging_object_key, s3_upload_id)` belongs to a currently active
    /// `uploading` or `completing` session in PostgreSQL.
    pub async fn is_active_multipart_upload(
        &self,
        object_key: &str,
        s3_upload_id: &str,
    ) -> ApiResult<bool> {
        let (exists,): (bool,) = sqlx::query_as(
            "SELECT EXISTS( \
                 SELECT 1 FROM uploads \
                 WHERE staging_object_key = $1 \
                   AND s3_upload_id = $2 \
                   AND status IN ('uploading', 'completing') \
                   AND expires_at > clock_timestamp() \
             ) OR EXISTS(SELECT 1 FROM exports WHERE object_key=$1 AND status='running' \
                 AND lease_until > clock_timestamp() AND deadline > clock_timestamp())",
        )
        .bind(object_key)
        .bind(s3_upload_id)
        .fetch_one(&self.pool)
        .await?;
        Ok(exists)
    }

    /// Safety guard checked right before executing an outbox `DeleteObject`: returns `true`
    /// if `object_key` belongs to a registered asset, an export, or an active upload.
    pub async fn is_protected_object_key(&self, object_key: &str) -> ApiResult<bool> {
        let (exists,): (bool,) = sqlx::query_as(
            "SELECT EXISTS(SELECT 1 FROM assets WHERE object_key = $1) \
                 OR EXISTS(SELECT 1 FROM exports WHERE object_key = $1) \
                 OR EXISTS( \
                     SELECT 1 FROM uploads \
                     WHERE staging_object_key = $1 \
                       AND status IN ('uploading', 'completing', 'verifying') \
                       AND expires_at > clock_timestamp() \
                 ) \
                 OR EXISTS( \
                     SELECT 1 FROM upload_parts p \
                     JOIN uploads u ON u.id = p.upload_id \
                     WHERE p.attempt_object_key = $1 \
                       AND u.status IN ('uploading', 'completing', 'verifying') \
                       AND u.expires_at > clock_timestamp() \
                 )",
        )
        .bind(object_key)
        .fetch_one(&self.pool)
        .await?;
        Ok(exists)
    }
}

pub(super) fn hash_slices(hashes: &[AssetHash]) -> Vec<&[u8]> {
    hashes.iter().map(|h| h.as_bytes().as_slice()).collect()
}

/// Report each missing hash once in first-seen order. Export creation runs
/// this query on its locked connection so the result remains valid until commit.
pub(super) async fn missing_assets<'a>(
    db: impl sqlx::Executor<'a, Database = Postgres>,
    user_id: Uuid,
    hashes: &[AssetHash],
) -> ApiResult<Vec<AssetHash>> {
    if hashes.is_empty() {
        return Ok(Vec::new());
    }
    let missing: Vec<Vec<u8>> = sqlx::query_scalar(
        "SELECT r.hash FROM unnest($2::bytea[]) WITH ORDINALITY AS r(hash, pos)
         WHERE NOT EXISTS (SELECT 1 FROM assets a WHERE a.user_id = $1 AND a.hash = r.hash)
         GROUP BY r.hash ORDER BY min(r.pos)",
    )
    .bind(user_id)
    .bind(hash_slices(hashes))
    .fetch_all(db)
    .await?;
    missing.iter().map(|h| parse_hash_bytes(h)).collect()
}

/// Compute `C = A \ (P ∪ ⋃ N(D))` (`docs/server_storage_format.md` §清理附件):
/// returns `BTreeMap<AssetHash, (size_bytes, object_key, sorted_hidden_refs)>` for all
/// unpinned assets past `protected_until` that have no `required = TRUE` reference.
async fn compute_releasable_assets_tx(
    tx: &mut Transaction<'_, Postgres>,
    user_id: Uuid,
    now: DateTime<Utc>,
) -> ApiResult<BTreeMap<AssetHash, (u64, String, Vec<DocHiddenRef>)>> {
    let asset_rows: Vec<(Vec<u8>, i64, String)> = sqlx::query_as(
        "SELECT a.hash, a.size_bytes, a.object_key \
         FROM unpinned_assets a \
         WHERE a.user_id = $1 \
           AND a.protected_until <= $2 \
           AND NOT EXISTS ( \
               SELECT 1 FROM asset_refs r \
               JOIN replicas rep ON rep.id = r.replica_id \
               WHERE rep.user_id = $1 \
                 AND rep.purged_at IS NULL \
                 AND r.hash = a.hash \
                 AND r.required = TRUE \
           )",
    )
    .bind(user_id)
    .bind(now)
    .fetch_all(&mut **tx)
    .await?;

    let mut out: BTreeMap<AssetHash, (u64, String, Vec<DocHiddenRef>)> = BTreeMap::new();
    if asset_rows.is_empty() {
        return Ok(out);
    }

    let candidate_hashes: Vec<Vec<u8>> = asset_rows.iter().map(|(h, _, _)| h.clone()).collect();
    for (hash_bytes, size_bytes, object_key) in asset_rows {
        out.insert(
            parse_hash_bytes(&hash_bytes)?,
            (size_bytes as u64, object_key, Vec::new()),
        );
    }

    let hidden_rows: Vec<(Vec<u8>, Uuid, JsonValue)> = sqlx::query_as(
        "SELECT r.hash, rep.doc_id, r.hidden_refs \
         FROM asset_refs r \
         JOIN replicas rep ON rep.id = r.replica_id \
         WHERE rep.user_id = $1 \
           AND rep.purged_at IS NULL \
           AND rep.doc_id IS NOT NULL \
           AND r.required = FALSE \
           AND r.hash = ANY($2)",
    )
    .bind(user_id)
    .bind(&candidate_hashes)
    .fetch_all(&mut **tx)
    .await?;

    for (hash_bytes, doc_id, hidden_json) in hidden_rows {
        let hash = parse_hash_bytes(&hash_bytes)?;
        if let Some((_, _, list)) = out.get_mut(&hash) {
            let parsed: Vec<HiddenRef> = serde_json::from_value(hidden_json)
                .map_err(|e| ApiError::Internal(format!("corrupt hidden_refs JSON: {e}")))?;
            list.extend(map_hidden_refs_for_doc(doc_id, parsed));
        }
    }

    for (_, _, list) in out.values_mut() {
        list.sort();
        list.dedup();
    }

    Ok(out)
}
