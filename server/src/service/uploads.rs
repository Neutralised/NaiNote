//! Asset discovery, resumable fixed-part uploads, S3 presigned downloads,
//! and unused attachment listing/release.

use std::collections::BTreeMap;
use std::sync::Arc;

use bytes::Bytes;
use chrono::{Duration, Utc};
use serde::{Deserialize, Serialize};
use serde_json::{Value as JsonValue, json};
use shared_core::{AssetHash, ContentDigest, MediaType, UploadLayout, Uuid};

use crate::error::{ApiError, ApiResult};
use crate::service::AppState;
use crate::store::{
    AcquirePartLeaseParams, AssetDescriptor, CompleteUploadOutcome, ConfirmPartParams,
    CreateUploadOutcome, CreateUploadParams, DeletionKind, DocHiddenRef, IdempotentCommit,
    PartLeaseOutcome, ReleaseAssetsParams, UnusedAssetEntry, UploadSessionView,
};

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MissingAssetsRequest {
    pub hashes: Vec<AssetHash>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct MissingAssetsResponse {
    pub missing: Vec<AssetHash>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CreateUploadRequest {
    pub hash: AssetHash,
    pub size: u64,
    pub media_type: MediaType,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct UploadStatusResponse {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub upload_id: Option<Uuid>,
    pub status: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub part_size: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub part_count: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub completed_parts: Option<Vec<u32>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub expires_at: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub asset: Option<AssetDescriptor>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error_code: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub message: Option<String>,
}

impl From<UploadSessionView> for UploadStatusResponse {
    fn from(v: UploadSessionView) -> Self {
        Self {
            upload_id: Some(v.upload_id),
            status: v.status,
            part_size: Some(v.part_size),
            part_count: Some(v.part_count),
            completed_parts: Some(v.completed_parts),
            expires_at: Some(v.expires_at.timestamp_millis()),
            asset: v.asset,
            error_code: v.error_code,
            message: v.error_message,
        }
    }
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PresignedDownloadResponse {
    pub url: String,
    pub expires_at: i64,
    pub size: u64,
    pub media_type: String,
    pub hash: AssetHash,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct UnusedAssetsResponse {
    pub assets: Vec<UnusedAssetEntry>,
}

#[derive(Clone, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ReleaseAssetSelection {
    pub hash: AssetHash,
    #[serde(default)]
    pub hidden_refs: Vec<DocHiddenRef>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ReleaseAssetsRequest {
    pub request_id: String,
    pub assets: Vec<ReleaseAssetSelection>,
}

pub async fn find_missing(
    state: &AppState,
    user_id: Uuid,
    req: MissingAssetsRequest,
) -> ApiResult<MissingAssetsResponse> {
    if req.hashes.len() > 2048 {
        return Err(ApiError::InvalidData("too many hashes in one query".into()));
    }
    let missing = state
        .store
        .find_missing_assets(user_id, &req.hashes)
        .await?;
    Ok(MissingAssetsResponse { missing })
}

pub async fn create_upload(
    state: &AppState,
    user_id: Uuid,
    req: CreateUploadRequest,
) -> ApiResult<UploadStatusResponse> {
    let layout = UploadLayout::new(req.media_type, req.size, state.config.upload_part_size)?;
    let now = Utc::now();
    let expires_at = now + Duration::seconds(state.config.upload_ttl_secs);
    let protection_until = now + Duration::seconds(state.config.asset_protection_secs);
    let object_id = Uuid::now_v7();
    let staging_key = format!("assets/{user_id}/{object_id}");

    let outcome = state
        .store
        .create_or_reuse_upload(CreateUploadParams {
            user_id,
            hash: req.hash,
            total_size: layout.total_size(),
            media_type: layout.media_type(),
            part_size: layout.part_size(),
            part_count: layout.part_count(),
            staging_object_key: &staging_key,
            expires_at,
            protection_until,
            recheck_window_secs: state.config.late_write_recheck_secs,
            now,
        })
        .await?;

    state.deletion_worker_wake.notify_one();

    match outcome {
        CreateUploadOutcome::AlreadyReady(asset) => Ok(UploadStatusResponse {
            upload_id: None,
            status: "ready".into(),
            part_size: None,
            part_count: None,
            completed_parts: None,
            expires_at: None,
            asset: Some(asset),
            error_code: None,
            message: None,
        }),
        CreateUploadOutcome::Session(view) => Ok(view.into()),
    }
}

pub async fn get_upload(
    state: &AppState,
    user_id: Uuid,
    upload_id: Uuid,
) -> ApiResult<UploadStatusResponse> {
    let view = state
        .store
        .get_upload_session(user_id, upload_id)
        .await?
        .ok_or(ApiError::NotFound)?;
    Ok(view.into())
}

/// Read-only preflight check before buffering a part body (`docs/protocol.md` §分片续传):
/// validates upload ownership, active `uploading` status, and `partNumber` bounds,
/// returning the exact expected byte length of `part_number`.
pub async fn preflight_upload_part(
    state: &AppState,
    user_id: Uuid,
    upload_id: Uuid,
    part_number: u32,
) -> ApiResult<u64> {
    let session = state
        .store
        .get_upload_session(user_id, upload_id)
        .await?
        .ok_or(ApiError::NotFound)?;
    if session.status != "uploading" {
        return Err(ApiError::UploadStateChanged);
    }
    let layout = UploadLayout::new(session.media_type, session.total_size, session.part_size)?;
    let (_, expected_len) = layout.part_bounds(part_number)?;
    Ok(expected_len)
}

/// Three-step part upload (`docs/server_storage_format.md` §写入分片):
/// 1. Read-only check on session & part bounds, buffer bounded part, verify length & `Content-Digest`.
/// 2. Acquire part write lease in PostgreSQL (`3 x 2` takeover matrix).
/// 3. Write to S3 outside DB tx, then atomically confirm ETag under matching lease.
pub async fn upload_part(
    state: &Arc<AppState>,
    user_id: Uuid,
    upload_id: Uuid,
    part_number: u32,
    expected_len: u64,
    content_digest_header: &str,
    body: Bytes,
) -> ApiResult<()> {
    if body.len() as u64 != expected_len {
        return Err(ApiError::InvalidData(format!(
            "expected part length {expected_len}, got {}",
            body.len()
        )));
    }
    let measured_sha256 = ContentDigest::verify_header(content_digest_header, &body)?;

    let session = state
        .store
        .get_upload_session(user_id, upload_id)
        .await?
        .ok_or(ApiError::NotFound)?;
    let layout = UploadLayout::new(session.media_type, session.total_size, session.part_size)?;

    let lease_id = Uuid::now_v7();
    let single_part_attempt_key =
        (layout.part_count() == 1).then(|| format!("assets/{user_id}/{}", Uuid::now_v7()));

    let lease_outcome = state
        .store
        .acquire_part_lease(AcquirePartLeaseParams {
            user_id,
            upload_id,
            part_number,
            expected_len,
            measured_sha256,
            lease_id,
            lease_secs: state.config.part_lease_secs,
            single_part_attempt_key: single_part_attempt_key.as_deref(),
            recheck_window_secs: state.config.late_write_recheck_secs,
        })
        .await?;

    let (staging_key, existing_mpu, part_count, media_type) = match lease_outcome {
        PartLeaseOutcome::AlreadyConfirmed => return Ok(()),
        PartLeaseOutcome::Acquired {
            staging_object_key,
            s3_upload_id,
            part_count,
            media_type,
        } => (staging_object_key, s3_upload_id, part_count, media_type),
    };

    let etag = if part_count == 1 {
        let target_key = single_part_attempt_key
            .as_deref()
            .expect("single-part upload uses per-attempt object key");
        state
            .objects
            .put_object(target_key, body, media_type.as_str())
            .await
            .map_err(|e| ApiError::Internal(format!("S3 PutObject error: {e}")))?
    } else {
        let mpu_id = match existing_mpu {
            Some(id) => id,
            None => {
                let created = state
                    .objects
                    .create_multipart_upload(&staging_key, media_type.as_str())
                    .await
                    .map_err(|e| {
                        ApiError::Internal(format!("S3 CreateMultipartUpload error: {e}"))
                    })?;
                match state
                    .store
                    .ensure_multipart_upload_id(user_id, upload_id, &created)
                    .await
                {
                    Ok(chosen) => {
                        if chosen != created
                            && let Err(e) = state
                                .objects
                                .abort_multipart_upload(&staging_key, &created)
                                .await
                        {
                            tracing::warn!(
                                error = %e,
                                %upload_id,
                                "failed immediate abort of surplus multipart upload; enqueueing cleanup"
                            );
                            if let Err(db_err) = state
                                .store
                                .record_late_upload_cleanup(
                                    user_id,
                                    upload_id,
                                    &staging_key,
                                    DeletionKind::AbortMultipart,
                                    Some(&created),
                                    state.config.late_write_recheck_secs,
                                )
                                .await
                            {
                                tracing::error!(error = %db_err, "failed to enqueue surplus multipart cleanup");
                            }
                            state.deletion_worker_wake.notify_one();
                        }
                        chosen
                    }
                    Err(err) => {
                        if let Err(e) = state
                            .objects
                            .abort_multipart_upload(&staging_key, &created)
                            .await
                        {
                            tracing::warn!(error = %e, %upload_id, "failed immediate abort of orphaned multipart upload");
                            if let Err(db_err) = state
                                .store
                                .record_late_upload_cleanup(
                                    user_id,
                                    upload_id,
                                    &staging_key,
                                    DeletionKind::AbortMultipart,
                                    Some(&created),
                                    state.config.late_write_recheck_secs,
                                )
                                .await
                            {
                                tracing::error!(error = %db_err, "failed to enqueue late multipart cleanup");
                            }
                            state.deletion_worker_wake.notify_one();
                        }
                        return Err(err);
                    }
                }
            }
        };

        state
            .objects
            .upload_part(&staging_key, &mpu_id, part_number, body)
            .await
            .map_err(|e| ApiError::Internal(format!("S3 UploadPart error: {e}")))?
    };

    let confirm_res = state
        .store
        .confirm_part_write(ConfirmPartParams {
            user_id,
            upload_id,
            part_number,
            lease_id,
            etag: &etag,
            single_part_attempt_key: single_part_attempt_key.as_deref(),
            recheck_window_secs: state.config.late_write_recheck_secs,
        })
        .await;

    state.deletion_worker_wake.notify_one();
    confirm_res
}

pub async fn complete_upload(
    state: &AppState,
    user_id: Uuid,
    upload_id: Uuid,
) -> ApiResult<(bool, UploadStatusResponse)> {
    match state
        .store
        .begin_complete_upload(
            user_id,
            upload_id,
            state.config.asset_protection_secs,
            state.config.late_write_recheck_secs,
        )
        .await?
    {
        CompleteUploadOutcome::Ready(asset) => {
            state.deletion_worker_wake.notify_one();
            Ok((
                true,
                UploadStatusResponse {
                    upload_id: Some(upload_id),
                    status: "ready".into(),
                    part_size: None,
                    part_count: None,
                    completed_parts: None,
                    expires_at: None,
                    asset: Some(asset),
                    error_code: None,
                    message: None,
                },
            ))
        }
        CompleteUploadOutcome::Processing(view) => {
            state.upload_worker_wake.notify_one();
            Ok((false, view.into()))
        }
    }
}

pub async fn cancel_upload(state: &AppState, user_id: Uuid, upload_id: Uuid) -> ApiResult<()> {
    state
        .store
        .cancel_upload(user_id, upload_id, state.config.late_write_recheck_secs)
        .await?;
    state.deletion_worker_wake.notify_one();
    Ok(())
}

pub async fn presign_asset(
    state: &AppState,
    user_id: Uuid,
    hash: AssetHash,
) -> ApiResult<PresignedDownloadResponse> {
    let stored = state
        .store
        .get_asset(user_id, hash)
        .await?
        .ok_or(ApiError::NotFound)?;
    let now = Utc::now();
    let ttl = state.config.presign_ttl_secs;
    let url = state
        .objects
        .presign_get(&stored.object_key, ttl)
        .await
        .map_err(|e| ApiError::Internal(format!("failed to presign S3 download URL: {e}")))?;
    let expires_at = (now + Duration::seconds(ttl as i64)).timestamp_millis();
    Ok(PresignedDownloadResponse {
        url,
        expires_at,
        size: stored.descriptor.size,
        media_type: stored.descriptor.media_type.as_str().to_owned(),
        hash: stored.descriptor.hash,
    })
}

pub async fn list_unused(state: &AppState, user_id: Uuid) -> ApiResult<UnusedAssetsResponse> {
    let assets = state.store.list_unused_assets(user_id, Utc::now()).await?;
    Ok(UnusedAssetsResponse { assets })
}

pub async fn release_assets(
    state: &AppState,
    user_id: Uuid,
    req: ReleaseAssetsRequest,
) -> ApiResult<(u16, JsonValue)> {
    let request_id = req.request_id.trim();
    if request_id.is_empty() || request_id.len() > 128 {
        return Err(ApiError::InvalidData("requestId".into()));
    }
    let mut confirmed_map: BTreeMap<AssetHash, Vec<DocHiddenRef>> = BTreeMap::new();
    for item in req.assets {
        let mut refs = item.hidden_refs;
        refs.sort();
        refs.dedup();
        if confirmed_map.insert(item.hash, refs).is_some() {
            return Err(ApiError::InvalidData(
                "duplicate asset hash in release list".into(),
            ));
        }
    }

    let canonical_payload = serde_json::to_vec(&json!({
        "op": "assets_release",
        "confirmed": &confirmed_map,
    }))
    .map_err(|e| ApiError::Internal(e.to_string()))?;
    let request_hash = AssetHash::digest(&canonical_payload);

    let released_hashes: Vec<AssetHash> = confirmed_map.keys().copied().collect();
    let response_template = json!({ "released": released_hashes });
    let now = Utc::now();
    let idempotency_expires = now + Duration::days(state.config.idempotency_retention_days);

    match state
        .store
        .release_unused_assets(ReleaseAssetsParams {
            user_id,
            request_id,
            request_hash,
            confirmed: &confirmed_map,
            response_template: &response_template,
            idempotency_expires_at: idempotency_expires,
            now,
        })
        .await?
    {
        IdempotentCommit::Replay { status_code, body } => Ok((status_code, body)),
        IdempotentCommit::Executed(()) => {
            state.deletion_worker_wake.notify_one();
            Ok((200, response_template))
        }
    }
}
