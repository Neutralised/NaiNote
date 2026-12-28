//! Account-scoped cloud export jobs. Status reads never fetch frozen snapshots.

use chrono::{DateTime, Duration, Utc};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use shared_core::{AssetHash, Uuid, WireVersion};
use sqlx::{Postgres, Row, Transaction};

use super::assets::{hash_slices, missing_assets};
use super::{
    DeletionKind, PgStore, database_time, enqueue_deletion_tx, lock_user_exclusive,
    lock_user_shared, lookup_idempotency_tx, parse_hash_bytes, parse_wire_version,
    save_idempotency_tx,
};
use crate::error::{ApiError, ApiResult};

pub(crate) const EXPORT_OPERATION: &str = "create_export";

pub(crate) struct CreateExportParams<'a> {
    pub user_id: Uuid,
    pub doc_id: Uuid,
    pub request_id: &'a str,
    pub request_hash: AssetHash,
    pub format: ExportFormat,
    pub workspace_position: i64,
    pub title: Option<&'a str>,
    pub version: &'a WireVersion,
    pub snapshot: &'a [u8],
    pub required: &'a [AssetHash],
    pub deadline_after: Duration,
    pub replay_window: Duration,
}

#[derive(Clone, Copy, Debug, Deserialize, Serialize, sqlx::Type)]
#[serde(rename_all = "snake_case")]
#[sqlx(type_name = "text", rename_all = "snake_case")]
pub enum ExportFormat {
    Pdf,
    MarkdownZip,
}

impl ExportFormat {
    pub(crate) fn media_type(self) -> &'static str {
        match self {
            Self::Pdf => "application/pdf",
            Self::MarkdownZip => "application/zip",
        }
    }
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ExportJob {
    pub job_id: Uuid,
    pub format: ExportFormat,
    #[serde(flatten)]
    pub status: ExportStatus,
}

#[derive(Serialize)]
#[serde(
    tag = "status",
    rename_all = "lowercase",
    rename_all_fields = "camelCase"
)]
pub enum ExportStatus {
    Queued,
    Running,
    Completed {
        size: i64,
        hash: AssetHash,
        media_type: &'static str,
        #[serde(with = "chrono::serde::ts_milliseconds")]
        expires_at: DateTime<Utc>,
    },
    Failed {
        error_code: String,
    },
    Cancelled,
}

impl PgStore {
    /// The processing deadline and the completed file's retention period are
    /// independent. Recheck both under the same account lock as purge.
    pub(super) async fn expire_exports(&self, recheck_window_secs: i64) -> ApiResult<()> {
        let users: Vec<Uuid> = sqlx::query_scalar(
            "SELECT user_id FROM exports
             WHERE status IN ('queued', 'running') AND deadline <= statement_timestamp()
             UNION
             SELECT user_id FROM exports
             WHERE status = 'completed' AND object_key IS NOT NULL
               AND expires_at <= statement_timestamp()",
        )
        .fetch_all(&self.pool)
        .await?;
        for user_id in users {
            let mut tx = self.pool.begin().await?;
            lock_user_exclusive(&mut tx, user_id).await?;
            let timed_out = sqlx::query_as(
                "UPDATE exports
                 SET status = 'failed', lease_id = NULL, lease_until = NULL, error_code = 'EXPORT_TIMEOUT', title = NULL,
                     version = NULL, snapshot = NULL, object_key = NULL
                 WHERE user_id = $1 AND status IN ('queued', 'running')
                   AND deadline <= statement_timestamp()
                 RETURNING OLD.id, OLD.object_key",
            )
            .bind(user_id)
            .fetch_all(&mut *tx)
            .await?;
            release_export_resources_tx(&mut tx, user_id, timed_out, recheck_window_secs).await?;

            // Retain completion metadata for status queries and request replays.
            let expired_keys: Vec<String> = sqlx::query_scalar(
                "UPDATE exports SET object_key = NULL
                 WHERE user_id = $1 AND status = 'completed' AND object_key IS NOT NULL
                   AND expires_at <= statement_timestamp()
                 RETURNING OLD.object_key",
            )
            .bind(user_id)
            .fetch_all(&mut *tx)
            .await?;
            for key in expired_keys {
                enqueue_deletion_tx(
                    &mut tx,
                    user_id,
                    &key,
                    DeletionKind::DeleteObject,
                    None,
                    None,
                    None,
                )
                .await?;
            }
            tx.commit().await?;
        }
        Ok(())
    }

    /// `None` asks the caller to read the title again after a workspace change.
    pub(crate) async fn create_export(
        &self,
        p: CreateExportParams<'_>,
    ) -> ApiResult<Option<Value>> {
        let mut tx = self.pool.begin().await?;
        lock_user_shared(&mut tx, p.user_id).await?;
        let rows = sqlx::query(
            "SELECT kind, initialized, paused, head_position, version, purged_at IS NOT NULL AS purged
             FROM replicas WHERE user_id = $1 AND (kind = 'workspace' OR doc_id = $2)
             ORDER BY id FOR UPDATE",
        )
        .bind(p.user_id)
        .bind(p.doc_id)
        .fetch_all(&mut *tx)
        .await?;

        // All exports for this account lock its workspace. A concurrent retry may
        // have committed while we prepared the snapshot or waited for those locks.
        let now = database_time(&mut tx).await?;
        if let Some((_, body)) = lookup_idempotency_tx(
            &mut tx,
            p.user_id,
            p.request_id,
            EXPORT_OPERATION,
            p.request_hash,
            now,
        )
        .await?
        {
            return Ok(Some(body));
        }
        if rows.len() != 2 {
            return Err(ApiError::NotFound);
        }
        let mut stale_workspace = false;
        for row in rows {
            if row.try_get::<bool, _>("purged")? {
                return Err(ApiError::DocPurged {
                    final_version: parse_wire_version(row.try_get("version")?)?,
                });
            }
            if row.try_get::<bool, _>("paused")? {
                return Err(ApiError::ReplicaPaused);
            }
            if row.try_get::<&str, _>("kind")? == "workspace" {
                stale_workspace = row.try_get::<i64, _>("head_position")? != p.workspace_position;
            } else if !row.try_get::<bool, _>("initialized")? {
                return Err(ApiError::DocNotInitialized);
            } else if parse_wire_version(row.try_get("version")?)? != *p.version {
                return Err(ApiError::VersionChanged);
            }
        }
        if stale_workspace {
            return Ok(None);
        }
        // A concurrent purge removes the title from the workspace projection.
        // Only interpret its absence after checking the locked note's final version.
        let title = p.title.ok_or(ApiError::VersionChanged)?;

        // The shared account lock prevents release or GC between this check and
        // pinning. Reject missing originals before writing a potentially large snapshot.
        let missing = missing_assets(&mut *tx, p.user_id, p.required).await?;
        if !missing.is_empty() {
            return Err(ApiError::MissingAssets(missing));
        }
        let job_id = Uuid::now_v7();
        sqlx::query(
            "INSERT INTO exports (id, user_id, doc_id, format, title, version, snapshot, deadline)
             VALUES ($1, $2, $3, $4, $5, $6, $7, $8)",
        )
        .bind(job_id)
        .bind(p.user_id)
        .bind(p.doc_id)
        .bind(p.format)
        .bind(title)
        .bind(sqlx::types::Json(p.version))
        .bind(p.snapshot)
        .bind(now + p.deadline_after)
        .execute(&mut *tx)
        .await?;
        if !p.required.is_empty() {
            sqlx::query(
                "INSERT INTO export_asset_pins (export_id, user_id, hash, object_key)
                 SELECT $1, user_id, hash, object_key FROM assets
                 WHERE user_id = $2 AND hash = ANY($3) ORDER BY hash",
            )
            .bind(job_id)
            .bind(p.user_id)
            .bind(hash_slices(p.required))
            .execute(&mut *tx)
            .await?;
        }
        let body = json!({"jobId": job_id});
        save_idempotency_tx(
            &mut tx,
            p.user_id,
            p.request_id,
            EXPORT_OPERATION,
            p.request_hash,
            202,
            &body,
            now + p.replay_window,
        )
        .await?;
        tx.commit().await?;
        Ok(Some(body))
    }

    pub async fn get_export(&self, user_id: Uuid, job_id: Uuid) -> ApiResult<ExportJob> {
        let row = sqlx::query(
            "SELECT format, status, error_code, size_bytes, sha256, expires_at
             FROM exports WHERE user_id = $1 AND id = $2",
        )
        .bind(user_id)
        .bind(job_id)
        .fetch_optional(&self.pool)
        .await?
        .ok_or(ApiError::NotFound)?;

        let format: ExportFormat = row.try_get("format")?;
        let status = match row.try_get::<&str, _>("status")? {
            "queued" => ExportStatus::Queued,
            "running" => ExportStatus::Running,
            "completed" => ExportStatus::Completed {
                size: row.try_get("size_bytes")?,
                hash: parse_hash_bytes(row.try_get("sha256")?)?,
                media_type: format.media_type(),
                expires_at: row.try_get("expires_at")?,
            },
            "failed" => ExportStatus::Failed {
                error_code: row.try_get("error_code")?,
            },
            "cancelled" => ExportStatus::Cancelled,
            other => {
                return Err(ApiError::Internal(format!(
                    "unknown export status: {other}"
                )));
            }
        };
        Ok(ExportJob {
            job_id,
            format,
            status,
        })
    }
}

/// The purge transaction already owns the account and all target replica locks.
/// PostgreSQL 18 RETURNING OLD keeps the previous object keys for the deletion outbox.
pub(super) async fn cancel_purged_exports_tx(
    tx: &mut Transaction<'_, Postgres>,
    user_id: Uuid,
    doc_ids: &[Uuid],
    recheck_window_secs: i64,
) -> ApiResult<()> {
    let cancelled = sqlx::query_as(
        "UPDATE exports
         SET status = 'cancelled', lease_id = NULL, lease_until = NULL, title = NULL, version = NULL, snapshot = NULL,
             object_key = NULL, size_bytes = NULL, sha256 = NULL, expires_at = NULL
         WHERE user_id = $1 AND doc_id = ANY($2)
           AND status IN ('queued', 'running', 'completed')
         RETURNING OLD.id, OLD.object_key",
    )
    .bind(user_id)
    .bind(doc_ids)
    .fetch_all(&mut **tx)
    .await?;
    release_export_resources_tx(tx, user_id, cancelled, recheck_window_secs).await
}

async fn release_export_resources_tx(
    tx: &mut Transaction<'_, Postgres>,
    user_id: Uuid,
    jobs: Vec<(Uuid, Option<String>)>,
    recheck_window_secs: i64,
) -> ApiResult<()> {
    if jobs.is_empty() {
        return Ok(());
    }
    let ids: Vec<_> = jobs.iter().map(|(id, _)| *id).collect();
    sqlx::query("DELETE FROM export_asset_pins WHERE export_id = ANY($1)")
        .bind(&ids)
        .execute(&mut **tx)
        .await?;
    for (_, key) in jobs {
        if let Some(key) = key {
            enqueue_deletion_tx(
                tx,
                user_id,
                &key,
                DeletionKind::DeleteObject,
                None,
                None,
                Some(recheck_window_secs),
            )
            .await?;
        }
    }
    Ok(())
}

pub(crate) struct ExportAttempt {
    pub id: Uuid,
    user: Uuid,
    lease: Uuid,
    pub key: String,
    pub title: String,
    pub version: WireVersion,
    pub snapshot: Vec<u8>,
    pub pins: std::collections::HashMap<AssetHash, String>,
    pub attempts: i32,
}

pub(crate) enum ExportResult {
    Published { size: i64, hash: AssetHash },
    Failed(&'static str),
    Retry,
}

impl PgStore {
    pub(crate) async fn claim_export(
        &self,
        format: ExportFormat,
        secs: i64,
        recheck: i64,
        max_attempts: i32,
    ) -> ApiResult<Option<ExportAttempt>> {
        let (mut tx, id, user, abandoned) = loop {
            let mut tx = self.pool.begin().await?;
            let candidate = sqlx::query_as::<_, (Uuid, Uuid, Option<String>, i32)>(
                "SELECT id,user_id,object_key,attempts FROM exports
             WHERE format=$1 AND status IN ('queued','running')
               AND retry_at <= statement_timestamp() AND deadline > statement_timestamp()
               AND (lease_until IS NULL OR lease_until <= statement_timestamp())
             ORDER BY retry_at,id LIMIT 1 FOR UPDATE SKIP LOCKED",
            )
            .bind(format)
            .fetch_optional(&mut *tx)
            .await?;
            let Some((id, user, abandoned, attempts)) = candidate else {
                return Ok(None);
            };
            if attempts >= max_attempts {
                sqlx::query(
                    "UPDATE exports SET status='failed',error_code='ATTEMPTS_EXHAUSTED',
                     title=NULL,snapshot=NULL,version=NULL,lease_id=NULL,lease_until=NULL,object_key=NULL
                     WHERE id=$1",
                )
                .bind(id)
                .execute(&mut *tx)
                .await?;
                release_export_resources_tx(&mut tx, user, vec![(id, abandoned)], recheck).await?;
                tx.commit().await?;
                continue;
            }
            break (tx, id, user, abandoned);
        };

        if let Some(key) = abandoned {
            enqueue_deletion_tx(
                &mut tx,
                user,
                &key,
                DeletionKind::DeleteObject,
                None,
                None,
                Some(recheck),
            )
            .await?;
        }
        let lease = Uuid::now_v7();
        let key = format!("exports/{user}/{id}/{lease}");
        let row = sqlx::query(
            "UPDATE exports SET status='running', lease_id=$2, object_key=$3, attempts=attempts+1,
             lease_until=LEAST(deadline, clock_timestamp()+make_interval(secs=>$4))
             WHERE id=$1 RETURNING title,version,snapshot,attempts",
        )
        .bind(id)
        .bind(lease)
        .bind(&key)
        .bind(secs as f64)
        .fetch_one(&mut *tx)
        .await?;
        let pins = sqlx::query_as::<_, (Vec<u8>, String)>(
            "SELECT hash,object_key FROM export_asset_pins WHERE export_id=$1",
        )
        .bind(id)
        .fetch_all(&mut *tx)
        .await?
        .into_iter()
        .map(|(h, k)| Ok((parse_hash_bytes(&h)?, k)))
        .collect::<ApiResult<_>>()?;
        let task = ExportAttempt {
            id,
            user,
            lease,
            key,
            title: row.try_get("title")?,
            version: parse_wire_version(row.try_get("version")?)?,
            snapshot: row.try_get("snapshot")?,
            attempts: row.try_get("attempts")?,
            pins,
        };
        tx.commit().await?;
        Ok(Some(task))
    }

    pub(crate) async fn renew_export(&self, task: &ExportAttempt, secs: i64) -> ApiResult<bool> {
        let result = sqlx::query(
            "WITH locked AS (SELECT id, LEAST(lease_until,deadline) AS valid_until FROM exports
             WHERE id=$1 AND lease_id=$2 AND status='running' FOR UPDATE)
            UPDATE exports e
            SET lease_until=LEAST(deadline,clock_timestamp()+make_interval(secs=>$3))
            FROM locked WHERE e.id=locked.id AND locked.valid_until>clock_timestamp()",
        )
        .bind(task.id)
        .bind(task.lease)
        .bind(secs as f64)
        .execute(&self.pool)
        .await?;
        Ok(result.rows_affected() == 1)
    }

    pub(crate) async fn finish_export(
        &self,
        task: &ExportAttempt,
        result: ExportResult,
        recheck: i64,
    ) -> ApiResult<()> {
        let mut tx = self.pool.begin().await?;
        lock_user_shared(&mut tx, task.user).await?;
        // Check the clock only after acquiring both locks. A purge or takeover may
        // have completed while this worker was waiting for either one.
        let limit: Option<DateTime<Utc>> = sqlx::query_scalar(
            "SELECT LEAST(lease_until,deadline) FROM exports
            WHERE id=$1 AND status='running' AND lease_id=$2 FOR UPDATE",
        )
        .bind(task.id)
        .bind(task.lease)
        .fetch_optional(&mut *tx)
        .await?;
        let now = database_time(&mut tx).await?;
        if limit.is_none_or(|until| until <= now) {
            // A slow PUT or multipart completion may outlive even the final
            // deletion recheck. Each lease writes a distinct, never reused key.
            if matches!(result, ExportResult::Published { .. }) {
                enqueue_deletion_tx(
                    &mut tx,
                    task.user,
                    &task.key,
                    DeletionKind::DeleteObject,
                    None,
                    None,
                    None,
                )
                .await?;
                tx.commit().await?;
            }
            return Ok(());
        }
        let mut discard = None;
        match result {
            ExportResult::Published { size, hash } => {
                sqlx::query(
                    "UPDATE exports SET status='completed', title=NULL, version=NULL,
                     snapshot=NULL, lease_id=NULL, lease_until=NULL,
                     size_bytes=$2, sha256=$3, expires_at=$4 WHERE id=$1",
                )
                .bind(task.id)
                .bind(size)
                .bind(hash.as_bytes().as_slice())
                .bind(now + Duration::days(1))
                .execute(&mut *tx)
                .await?;
            }
            ExportResult::Failed(code) => {
                sqlx::query(
                    "UPDATE exports SET status='failed',error_code=$2,
                     title=NULL, version=NULL, snapshot=NULL,
                    lease_id=NULL,lease_until=NULL,object_key=NULL WHERE id=$1",
                )
                .bind(task.id)
                .bind(code)
                .execute(&mut *tx)
                .await?;
                discard = Some(task.key.clone());
            }
            ExportResult::Retry => {
                sqlx::query(
                    "UPDATE exports SET status='queued',lease_id=NULL,lease_until=NULL,
                    object_key=NULL,retry_at=$2 WHERE id=$1",
                )
                .bind(task.id)
                .bind(now + Duration::seconds(1 << task.attempts.min(6)))
                .execute(&mut *tx)
                .await?;
                enqueue_deletion_tx(
                    &mut tx,
                    task.user,
                    &task.key,
                    DeletionKind::DeleteObject,
                    None,
                    None,
                    Some(recheck),
                )
                .await?;
                tx.commit().await?;
                return Ok(());
            }
        }
        release_export_resources_tx(&mut tx, task.user, vec![(task.id, discard)], recheck).await?;
        tx.commit().await?;
        Ok(())
    }
}

pub(crate) struct Download {
    pub key: String,
    pub size: u64,
    pub hash: AssetHash,
    pub format: ExportFormat,
    pub expires: DateTime<Utc>,
    pub now: DateTime<Utc>,
}

impl PgStore {
    pub(crate) async fn export_download(&self, user: Uuid, id: Uuid) -> ApiResult<Download> {
        let row = sqlx::query(
            "SELECT e.status,e.format,e.object_key,e.sha256,e.size_bytes,e.expires_at,
            r.purged_at IS NOT NULL AS purged,clock_timestamp() AS now FROM exports e
            JOIN replicas r USING(user_id,doc_id) WHERE e.user_id=$1 AND e.id=$2",
        )
        .bind(user)
        .bind(id)
        .fetch_optional(&self.pool)
        .await?
        .ok_or(ApiError::NotFound)?;
        match row.try_get::<&str, _>("status")? {
            "cancelled" => return Err(ApiError::ExportUnavailable),
            _ if row.try_get("purged")? => return Err(ApiError::ExportUnavailable),
            "completed" => (),
            _ => return Err(ApiError::ExportNotReady),
        }
        Ok(Download {
            key: row
                .try_get::<Option<_>, _>("object_key")?
                .ok_or(ApiError::ExportUnavailable)?,
            size: row.try_get::<i64, _>("size_bytes")? as u64,
            hash: parse_hash_bytes(row.try_get("sha256")?)?,
            format: row.try_get("format")?,
            expires: row.try_get("expires_at")?,
            now: row.try_get("now")?,
        })
    }
}
