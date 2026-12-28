//! Concrete PostgreSQL 18 storage layer (`PgStore`), split by domain into
//! `sessions`, `replicas`, `uploads`, `assets`, and `exports`.

mod assets;
mod exports;
mod replicas;
mod sessions;
mod uploads;

pub(crate) use exports::{CreateExportParams, EXPORT_OPERATION, ExportAttempt, ExportResult};
pub use exports::{ExportFormat, ExportJob, ExportStatus};

use std::collections::{BTreeMap, BTreeSet};

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use serde_json::Value as JsonValue;
use shared_core::{
    AssetHash, HiddenRef, MediaType, NoteAssets, Uuid, VerifiedAssetMeta, WireVersion,
};
use sqlx::postgres::PgPoolOptions;
use sqlx::{PgPool, Postgres, Transaction};

use crate::error::{ApiError, ApiResult};

#[derive(Clone)]
pub struct PgStore {
    pub(crate) pool: PgPool,
    pub(crate) cluster_id: Uuid,
}

impl PgStore {
    pub async fn connect_and_migrate(database_url: &str) -> Result<Self, sqlx::Error> {
        let pool = PgPoolOptions::new()
            .max_connections(16)
            .connect(database_url)
            .await?;
        Self::migrate(pool).await
    }

    pub async fn migrate(pool: PgPool) -> Result<Self, sqlx::Error> {
        sqlx::migrate!("./migrations").run(&pool).await?;

        let candidate_id = Uuid::now_v7();
        sqlx::query(
            "INSERT INTO storage_meta (singleton, cluster_id) \
             VALUES (TRUE, $1) \
             ON CONFLICT (singleton) DO NOTHING",
        )
        .bind(candidate_id)
        .execute(&pool)
        .await?;

        let (cluster_id,): (Uuid,) =
            sqlx::query_as("SELECT cluster_id FROM storage_meta WHERE singleton = TRUE")
                .fetch_one(&pool)
                .await?;

        Ok(Self { pool, cluster_id })
    }

    pub fn pool(&self) -> &PgPool {
        &self.pool
    }

    pub fn cluster_id(&self) -> Uuid {
        self.cluster_id
    }

    pub(crate) async fn bucket_id(&self) -> Result<Option<Uuid>, sqlx::Error> {
        sqlx::query_scalar("SELECT bucket_id FROM storage_meta WHERE cluster_id = $1")
            .bind(self.cluster_id)
            .fetch_one(&self.pool)
            .await
    }

    /// Concurrent first starts may agree on a bucket but must never switch it.
    pub(crate) async fn bind_bucket(&self, bucket_id: Uuid) -> Result<bool, sqlx::Error> {
        let result = sqlx::query(
            "UPDATE storage_meta SET bucket_id = $2
             WHERE cluster_id = $1 AND (bucket_id IS NULL OR bucket_id = $2)",
        )
        .bind(self.cluster_id)
        .bind(bucket_id)
        .execute(&self.pool)
        .await?;
        Ok(result.rows_affected() == 1)
    }

    /// Check whether `(user_id, request_id)` has already committed under `users FOR SHARE`,
    /// returning `Some((status_code, body))` on exact replay or `Err(RequestIdConflict)` on mismatch.
    pub async fn check_idempotency(
        &self,
        user_id: Uuid,
        request_id: &str,
        expected_operation: &str,
        expected_hash: AssetHash,
        now: DateTime<Utc>,
    ) -> ApiResult<Option<(u16, JsonValue)>> {
        let mut tx = self.pool.begin().await?;
        lock_user_shared(&mut tx, user_id).await?;
        let res = lookup_idempotency_tx(
            &mut tx,
            user_id,
            request_id,
            expected_operation,
            expected_hash,
            now,
        )
        .await?;
        tx.commit().await?;
        Ok(res)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum CredentialDelivery {
    Cookie,
    Token,
}

impl CredentialDelivery {
    pub fn parse(s: &str) -> Option<Self> {
        match s {
            "cookie" => Some(Self::Cookie),
            "token" => Some(Self::Token),
            _ => None,
        }
    }

    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Cookie => "cookie",
            Self::Token => "token",
        }
    }
}

#[derive(Clone, Debug)]
pub struct UserAuthRecord {
    pub user_id: Uuid,
    pub password_hash: String,
}

#[derive(Clone, Debug)]
pub struct AuthenticatedToken {
    pub user_id: Uuid,
    pub session_id: Uuid,
    pub delivery: CredentialDelivery,
    pub token_expires_at: DateTime<Utc>,
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct QuotaInfo {
    pub quota_bytes: i64,
    pub used_bytes: i64,
    pub reserved_bytes: i64,
}

pub struct CreateSessionParams<'a> {
    pub user_id: Uuid,
    pub device_name: &'a str,
    pub delivery: CredentialDelivery,
    pub credential_hash: &'a [u8; 32],
    pub session_expires_at: DateTime<Utc>,
    pub access_token_hash: &'a [u8; 32],
    pub access_expires_at: DateTime<Utc>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ReplicaTarget {
    Workspace,
    Note(Uuid),
}

#[derive(Clone, Debug)]
pub struct ReplicaMeta {
    pub replica_id: Uuid,
    pub initialized: bool,
    pub paused: bool,
    pub head_position: i64,
    pub version: WireVersion,
    pub purged_at: Option<DateTime<Utc>>,
}

#[derive(Clone, Debug)]
pub struct StoredCheckpoint {
    pub position: i64,
    pub version: WireVersion,
    pub validator_version: i32,
    pub data: Vec<u8>,
}

#[derive(Clone, Debug)]
pub struct StoredUpdate {
    pub position: i64,
    pub data: Vec<u8>,
}

#[derive(Clone, Debug)]
pub enum ReplicaReadOutcome {
    NotFound,
    Purged {
        final_version: WireVersion,
    },
    Paused,
    Corrupt {
        replica_id: Uuid,
    },
    /// Contiguous tail updates `(after_position, head_position]` starting from a cached replica.
    DeltaFromCache {
        meta: ReplicaMeta,
        updates: Vec<StoredUpdate>,
    },
    /// Full checkpoint + tail updates `(checkpoint.position, head_position]`.
    FullRecovery {
        meta: ReplicaMeta,
        checkpoint: Option<StoredCheckpoint>,
        updates: Vec<StoredUpdate>,
    },
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PushCommitOutcome {
    Committed { new_position: i64 },
    StaleHead,
}

pub struct CommitPushParams<'a> {
    pub user_id: Uuid,
    pub replica_id: Uuid,
    pub target: ReplicaTarget,
    pub expected_head_position: i64,
    pub update_bytes: &'a [u8],
    pub new_version: &'a WireVersion,
    pub note_assets: Option<&'a NoteAssets>,
    pub discovered_workspace_notes: Option<&'a [Uuid]>,
    pub protection_until: DateTime<Utc>,
    pub now: DateTime<Utc>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AssetDescriptor {
    pub hash: AssetHash,
    pub size: u64,
    pub media_type: MediaType,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub page_count: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub width: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub height: Option<u32>,
}

#[derive(Clone, Debug)]
pub struct StoredAsset {
    pub object_key: String,
    pub descriptor: AssetDescriptor,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FrozenPart {
    pub part_number: u32,
    pub etag: String,
}

#[derive(Clone, Debug)]
pub struct UploadSessionView {
    pub upload_id: Uuid,
    pub expected_hash: AssetHash,
    pub total_size: u64,
    pub media_type: MediaType,
    pub status: String,
    pub part_size: u64,
    pub part_count: u32,
    pub completed_parts: Vec<u32>,
    pub expires_at: DateTime<Utc>,
    pub asset: Option<AssetDescriptor>,
    pub error_code: Option<String>,
    pub error_message: Option<String>,
}

#[derive(Clone, Debug)]
pub enum CreateUploadOutcome {
    AlreadyReady(AssetDescriptor),
    Session(UploadSessionView),
}

pub struct CreateUploadParams<'a> {
    pub user_id: Uuid,
    pub hash: AssetHash,
    pub total_size: u64,
    pub media_type: MediaType,
    pub part_size: u64,
    pub part_count: u32,
    pub staging_object_key: &'a str,
    pub expires_at: DateTime<Utc>,
    pub protection_until: DateTime<Utc>,
    pub recheck_window_secs: i64,
    pub now: DateTime<Utc>,
}

#[derive(Clone, Debug)]
pub enum PartLeaseOutcome {
    AlreadyConfirmed,
    Acquired {
        staging_object_key: String,
        s3_upload_id: Option<String>,
        part_count: u32,
        media_type: MediaType,
    },
}

pub struct AcquirePartLeaseParams<'a> {
    pub user_id: Uuid,
    pub upload_id: Uuid,
    pub part_number: u32,
    pub expected_len: u64,
    pub measured_sha256: AssetHash,
    pub lease_id: Uuid,
    pub lease_secs: i64,
    pub single_part_attempt_key: Option<&'a str>,
    pub recheck_window_secs: i64,
}

pub struct ConfirmPartParams<'a> {
    pub user_id: Uuid,
    pub upload_id: Uuid,
    pub part_number: u32,
    pub lease_id: Uuid,
    pub etag: &'a str,
    pub single_part_attempt_key: Option<&'a str>,
    pub recheck_window_secs: i64,
}

#[derive(Clone, Debug)]
pub enum CompleteUploadOutcome {
    Ready(AssetDescriptor),
    Processing(UploadSessionView),
}

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DocHiddenRef {
    pub doc_id: Uuid,
    pub unit_id: Uuid,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub block_id: Option<Uuid>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UnusedAssetEntry {
    pub hash: AssetHash,
    pub size: u64,
    pub hidden_refs: Vec<DocHiddenRef>,
}

#[derive(Clone, Debug)]
pub enum IdempotentCommit<T> {
    Replay { status_code: u16, body: JsonValue },
    Executed(T),
}

pub struct ReleaseAssetsParams<'a> {
    pub user_id: Uuid,
    pub request_id: &'a str,
    pub request_hash: AssetHash,
    pub confirmed: &'a BTreeMap<AssetHash, Vec<DocHiddenRef>>,
    pub response_template: &'a JsonValue,
    pub idempotency_expires_at: DateTime<Utc>,
    pub now: DateTime<Utc>,
}

#[derive(Clone, Debug)]
pub enum PurgeCommitOutcome {
    StaleWorkspace,
    Committed,
}

pub struct PurgeWorkspaceParams<'a> {
    pub user_id: Uuid,
    pub request_id: &'a str,
    pub request_hash: AssetHash,
    pub workspace_replica_id: Uuid,
    pub expected_workspace_position: i64,
    pub workspace_update: &'a [u8],
    pub new_workspace_version: &'a WireVersion,
    pub expected_note_versions: &'a BTreeMap<Uuid, WireVersion>,
    pub response_body: &'a JsonValue,
    pub idempotency_expires_at: DateTime<Utc>,
    pub protection_until: DateTime<Utc>,
    pub recheck_window_secs: i64,
    pub now: DateTime<Utc>,
}

#[derive(Clone, Debug)]
pub struct ClaimedUploadTask {
    pub upload_id: Uuid,
    pub user_id: Uuid,
    pub expected_hash: AssetHash,
    pub total_size: u64,
    pub media_type: MediaType,
    pub part_count: u32,
    pub status: String,
    pub staging_object_key: String,
    pub s3_upload_id: Option<String>,
    pub frozen_parts: Vec<FrozenPart>,
    pub lease_id: Uuid,
    pub attempt_count: i32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DeletionKind {
    DeleteObject,
    AbortMultipart,
}

impl DeletionKind {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::DeleteObject => "delete_object",
            Self::AbortMultipart => "abort_multipart",
        }
    }

    pub fn parse(s: &str) -> Option<Self> {
        match s {
            "delete_object" => Some(Self::DeleteObject),
            "abort_multipart" => Some(Self::AbortMultipart),
            _ => None,
        }
    }
}

#[derive(Clone, Debug)]
pub struct ClaimedDeletionTask {
    pub id: Uuid,
    pub object_key: String,
    pub kind: DeletionKind,
    pub s3_upload_id: Option<String>,
    pub lease_id: Uuid,
    pub attempt_count: i32,
}

pub fn make_asset_descriptor(
    hash: AssetHash,
    size: u64,
    meta: &VerifiedAssetMeta,
) -> AssetDescriptor {
    match meta {
        VerifiedAssetMeta::Pdf { page_count, .. } => AssetDescriptor {
            hash,
            size,
            media_type: MediaType::Pdf,
            page_count: Some(*page_count),
            width: None,
            height: None,
        },
        VerifiedAssetMeta::Image {
            media_type,
            width,
            height,
        } => AssetDescriptor {
            hash,
            size,
            media_type: *media_type,
            page_count: None,
            width: Some(*width),
            height: Some(*height),
        },
    }
}

pub fn map_hidden_refs_for_doc(
    doc_id: Uuid,
    refs: impl IntoIterator<Item = HiddenRef>,
) -> Vec<DocHiddenRef> {
    refs.into_iter()
        .map(|r| DocHiddenRef {
            doc_id,
            unit_id: r.unit_id,
            block_id: r.block_id,
        })
        .collect()
}

pub(crate) fn parse_hash_bytes(bytes: &[u8]) -> ApiResult<AssetHash> {
    let arr: [u8; 32] = bytes
        .try_into()
        .map_err(|_| ApiError::Internal("corrupt 32-byte hash in database".into()))?;
    Ok(AssetHash::from_bytes(arr))
}

pub(crate) fn parse_media_type(raw: &str) -> ApiResult<MediaType> {
    MediaType::parse(raw)
        .map_err(|_| ApiError::Internal(format!("unknown media_type in database: {raw}")))
}

pub(crate) fn parse_wire_version(val: JsonValue) -> ApiResult<WireVersion> {
    serde_json::from_value(val)
        .map_err(|e| ApiError::Internal(format!("corrupt version JSON in database: {e}")))
}

// A volatile expression in the SELECT list may run before PostgreSQL waits for
// FOR UPDATE. Sample time in a separate statement after acquiring all row locks.
async fn database_time(tx: &mut Transaction<'_, Postgres>) -> ApiResult<DateTime<Utc>> {
    Ok(sqlx::query_scalar("SELECT clock_timestamp()")
        .fetch_one(&mut **tx)
        .await?)
}

pub(crate) async fn lock_user_shared(
    tx: &mut Transaction<'_, Postgres>,
    user_id: Uuid,
) -> ApiResult<()> {
    let row: Option<(Uuid,)> = sqlx::query_as("SELECT id FROM users WHERE id = $1 FOR SHARE")
        .bind(user_id)
        .fetch_optional(&mut **tx)
        .await?;
    if row.is_none() {
        return Err(ApiError::NotFound);
    }
    Ok(())
}

pub(crate) async fn lock_user_exclusive(
    tx: &mut Transaction<'_, Postgres>,
    user_id: Uuid,
) -> ApiResult<QuotaInfo> {
    let row: Option<(i64, i64, i64)> = sqlx::query_as(
        "SELECT quota_bytes, used_bytes, reserved_bytes FROM users WHERE id = $1 FOR UPDATE",
    )
    .bind(user_id)
    .fetch_optional(&mut **tx)
    .await?;
    let Some((quota_bytes, used_bytes, reserved_bytes)) = row else {
        return Err(ApiError::NotFound);
    };
    Ok(QuotaInfo {
        quota_bytes,
        used_bytes,
        reserved_bytes,
    })
}

type IdempotencyRow = (String, Vec<u8>, i16, JsonValue, DateTime<Utc>);

pub(crate) async fn lookup_idempotency_tx(
    tx: &mut Transaction<'_, Postgres>,
    user_id: Uuid,
    request_id: &str,
    expected_operation: &str,
    expected_hash: AssetHash,
    now: DateTime<Utc>,
) -> ApiResult<Option<(u16, JsonValue)>> {
    let row: Option<IdempotencyRow> = sqlx::query_as(
        "SELECT operation, request_hash, status_code, response_body, expires_at \
         FROM idempotency_keys \
         WHERE user_id = $1 AND request_id = $2",
    )
    .bind(user_id)
    .bind(request_id)
    .fetch_optional(&mut **tx)
    .await?;

    let Some((op, hash_bytes, status_code, body, expires_at)) = row else {
        return Ok(None);
    };

    if expires_at <= now {
        // A concurrent shared-lock request may already have replaced the expired entry.
        sqlx::query("DELETE FROM idempotency_keys WHERE user_id = $1 AND request_id = $2 AND expires_at <= $3")
            .bind(user_id)
            .bind(request_id)
            .bind(now)
            .execute(&mut **tx)
            .await?;
        return Ok(None);
    }

    let stored_hash = parse_hash_bytes(&hash_bytes)?;
    if op != expected_operation || stored_hash != expected_hash {
        return Err(ApiError::RequestIdConflict);
    }
    let code = u16::try_from(status_code)
        .map_err(|_| ApiError::Internal("invalid status_code in idempotency_keys".into()))?;
    Ok(Some((code, body)))
}

#[allow(clippy::too_many_arguments)]
pub(crate) async fn save_idempotency_tx(
    tx: &mut Transaction<'_, Postgres>,
    user_id: Uuid,
    request_id: &str,
    operation: &str,
    request_hash: AssetHash,
    status_code: u16,
    response_body: &JsonValue,
    expires_at: DateTime<Utc>,
) -> ApiResult<()> {
    sqlx::query(
        "INSERT INTO idempotency_keys \
         (user_id, request_id, operation, request_hash, status_code, response_body, expires_at) \
         VALUES ($1, $2, $3, $4, $5, $6, $7)",
    )
    .bind(user_id)
    .bind(request_id)
    .bind(operation)
    .bind(request_hash.as_bytes().as_slice())
    .bind(status_code as i16)
    .bind(response_body)
    .bind(expires_at)
    .execute(&mut **tx)
    .await?;
    Ok(())
}

pub(crate) async fn enqueue_deletion_tx(
    tx: &mut Transaction<'_, Postgres>,
    user_id: Uuid,
    object_key: &str,
    kind: DeletionKind,
    s3_upload_id: Option<&str>,
    upload_id: Option<Uuid>,
    recheck_window_secs: Option<i64>,
) -> ApiResult<()> {
    let window = recheck_window_secs.filter(|&s| s > 0).map(|s| s as f64);
    sqlx::query(
        "INSERT INTO storage_deletions \
         (id, user_id, object_key, kind, s3_upload_id, upload_id, status, recheck_until) \
         VALUES ( \
             $1, $2, $3, $4, $5, $6, 'pending', \
             CASE WHEN $7::double precision IS NOT NULL \
                  THEN clock_timestamp() + make_interval(secs => $7) \
                  ELSE NULL \
             END \
         )",
    )
    .bind(Uuid::now_v7())
    .bind(user_id)
    .bind(object_key)
    .bind(kind.as_str())
    .bind(s3_upload_id)
    .bind(upload_id)
    .bind(window)
    .execute(&mut **tx)
    .await?;
    Ok(())
}

/// Enqueue physical S3 cleanup for every physical object key associated with an upload
/// session (`uploads.staging_object_key` UNION all `upload_parts.attempt_object_key`,
/// plus `AbortMultipartUpload` if `s3_upload_id` was initialized), while protecting any
/// object key already published into `assets`.
pub(crate) async fn enqueue_upload_staging_cleanup_tx(
    tx: &mut Transaction<'_, Postgres>,
    upload_id: Uuid,
    user_id: Uuid,
    staging_object_key: &str,
    s3_upload_id: Option<&str>,
    recheck_window_secs: Option<i64>,
) -> ApiResult<()> {
    if let Some(mpu_id) = s3_upload_id {
        enqueue_deletion_tx(
            tx,
            user_id,
            staging_object_key,
            DeletionKind::AbortMultipart,
            Some(mpu_id),
            Some(upload_id),
            recheck_window_secs,
        )
        .await?;
    }

    let attempt_rows: Vec<(String,)> = sqlx::query_as(
        "SELECT DISTINCT attempt_object_key \
         FROM upload_parts \
         WHERE upload_id = $1 AND attempt_object_key IS NOT NULL",
    )
    .bind(upload_id)
    .fetch_all(&mut **tx)
    .await?;

    let mut candidate_keys = BTreeSet::new();
    candidate_keys.insert(staging_object_key.to_owned());
    for (attempt_key,) in attempt_rows {
        candidate_keys.insert(attempt_key);
    }

    let candidate_vec: Vec<String> = candidate_keys.iter().cloned().collect();
    let published_rows: Vec<(String,)> =
        sqlx::query_as("SELECT object_key FROM assets WHERE object_key = ANY($1)")
            .bind(&candidate_vec)
            .fetch_all(&mut **tx)
            .await?;
    for (published_key,) in published_rows {
        candidate_keys.remove(&published_key);
    }

    for key in candidate_keys {
        enqueue_deletion_tx(
            tx,
            user_id,
            &key,
            DeletionKind::DeleteObject,
            None,
            Some(upload_id),
            recheck_window_secs,
        )
        .await?;
    }
    Ok(())
}

/// Extend `assets.protected_until` to `GREATEST(protected_until, protection_until)` for
/// any asset in `previously_referenced` whose last reference across all account replicas
/// has just disappeared (`docs/server_storage_format.md` §清理附件).
pub(crate) async fn extend_protection_for_newly_unreferenced_tx(
    tx: &mut Transaction<'_, Postgres>,
    user_id: Uuid,
    previously_referenced: &[Vec<u8>],
    protection_until: DateTime<Utc>,
) -> ApiResult<()> {
    if previously_referenced.is_empty() {
        return Ok(());
    }
    sqlx::query(
        "UPDATE assets a \
         SET protected_until = GREATEST(a.protected_until, $3) \
         WHERE a.user_id = $1 \
           AND a.hash = ANY($2) \
           AND NOT EXISTS ( \
               SELECT 1 FROM asset_refs r \
               JOIN replicas rep ON rep.id = r.replica_id \
               WHERE rep.user_id = $1 AND rep.purged_at IS NULL AND r.hash = a.hash \
           )",
    )
    .bind(user_id)
    .bind(previously_referenced)
    .bind(protection_until)
    .execute(&mut **tx)
    .await?;
    Ok(())
}
