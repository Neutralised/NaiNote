//! Freeze a committed note outside the write transaction. Only the title needs
//! to be read again when an unrelated edit advances the workspace.

use std::sync::Arc;

use chrono::{Duration, Utc};
use serde::Deserialize;
use serde_json::Value;
use shared_core::{AssetHash, Uuid, WireVersion};

use super::replicas::{LoadedReplica, load_committed_replica};
use super::{AppState, parse_request_id};
use crate::error::{ApiError, ApiResult};
use crate::store::{CreateExportParams, EXPORT_OPERATION, ExportFormat, ReplicaTarget};

const MAX_WORKSPACE_RETRIES: usize = 8;

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CreateExportRequest {
    request_id: String,
    version: WireVersion,
    format: ExportFormat,
}

pub async fn create_export(
    state: &Arc<AppState>,
    user_id: Uuid,
    doc_id: Uuid,
    req: CreateExportRequest,
) -> ApiResult<Value> {
    let request_id = parse_request_id(&req.request_id)?;
    let canonical = serde_json::to_vec(&(doc_id, req.format, &req.version))
        .map_err(|e| ApiError::Internal(e.to_string()))?;
    let request_hash = AssetHash::digest(&canonical);
    let replay = || {
        state.store.check_idempotency(
            user_id,
            request_id,
            EXPORT_OPERATION,
            request_hash,
            Utc::now(),
        )
    };
    if let Some((_, body)) = replay().await? {
        return Ok(body);
    }

    let result = freeze_and_enqueue(state, user_id, doc_id, request_id, request_hash, &req).await;
    // A sibling request may already have succeeded before a new edit or purge
    // caused this attempt to fail during preparation, before the commit check.
    if matches!(
        result,
        Err(ApiError::VersionChanged
            | ApiError::DocPurged { .. }
            | ApiError::NotFound
            | ApiError::ReplicaPaused)
    ) && let Some((_, body)) = replay().await?
    {
        return Ok(body);
    }
    result
}

async fn freeze_and_enqueue(
    state: &Arc<AppState>,
    user_id: Uuid,
    doc_id: Uuid,
    request_id: &str,
    request_hash: AssetHash,
    req: &CreateExportRequest,
) -> ApiResult<Value> {
    let LoadedReplica::Note { meta, replica, .. } =
        load_committed_replica(state, user_id, ReplicaTarget::Note(doc_id)).await?
    else {
        unreachable!()
    };
    let note = replica.ok_or(ApiError::DocNotInitialized)?;
    if meta.version != req.version {
        return Err(ApiError::VersionChanged);
    }
    let permit = state
        .cpu_permits
        .clone()
        .acquire_owned()
        .await
        .map_err(|_| ApiError::Internal("CPU semaphore closed".into()))?;
    let format = match req.format {
        ExportFormat::MarkdownZip => shared_core::ExportFormat::MarkdownZip,
        ExportFormat::Pdf => shared_core::ExportFormat::Pdf,
    };
    let (snapshot, required) = tokio::task::spawn_blocking(move || {
        let _permit = permit;
        let required = note.export_assets(format)?;
        note.snapshot().map(|snapshot| (snapshot, required))
    })
    .await
    .map_err(|e| ApiError::Internal(format!("export snapshot task failed: {e}")))??;

    for _ in 0..MAX_WORKSPACE_RETRIES {
        let LoadedReplica::Workspace { meta, replica, .. } =
            load_committed_replica(state, user_id, ReplicaTarget::Workspace).await?
        else {
            unreachable!()
        };
        if let Some(body) = state
            .store
            .create_export(CreateExportParams {
                user_id,
                doc_id,
                request_id,
                request_hash,
                format: req.format,
                workspace_position: meta.head_position,
                title: replica.view().note_title(doc_id),
                version: &req.version,
                snapshot: &snapshot,
                required: &required,
                deadline_after: Duration::seconds(state.config.export_ttl_secs.into()),
                replay_window: Duration::days(state.config.idempotency_retention_days),
            })
            .await?
        {
            return Ok(body);
        }
    }
    Err(ApiError::VersionChanged)
}

pub(crate) async fn download(
    state: &AppState,
    user: Uuid,
    id: Uuid,
) -> ApiResult<super::uploads::PresignedDownloadResponse> {
    let file = state.store.export_download(user, id).await?;
    // SigV4 uses whole seconds. Pin the signing instant so rounding and SDK
    // scheduling cannot extend a URL beyond the object's retention deadline.
    let start = file.now.timestamp();
    let ttl = (file.expires.timestamp() - start).max(0) as u64;
    let ttl = ttl.min(state.config.presign_ttl_secs);
    if ttl == 0 {
        return Err(ApiError::ExportUnavailable);
    }
    let url = state
        .objects
        .presign_get(&file.key, file.now.into(), ttl)
        .await
        .map_err(|e| ApiError::Internal(e.to_string()))?;
    Ok(super::uploads::PresignedDownloadResponse {
        url,
        expires_at: (start + ttl as i64) * 1000,
        size: file.size,
        media_type: file.format.media_type().into(),
        hash: file.hash,
    })
}

mod markdown;
mod pdf;
mod worker;
pub use markdown::MarkdownZip;
pub use pdf::PdfExport;
pub use worker::{Exporter, FrozenNote, RenderError, run_export_once, run_export_worker};
