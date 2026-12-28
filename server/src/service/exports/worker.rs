//! One cancellable polling loop per installed format. Only a renderer for that
//! format may claim its jobs. Dropping the loop also stops its lease renewals.
use crate::{
    error::ApiResult,
    object_store::{ObjectStore, ObjectStoreError},
    service::{AppState, workers::MAX_TASK_ATTEMPTS},
    store::{ExportFormat, ExportResult},
};
use bytes::Bytes;
use memmap2::Mmap;
use shared_core::{AssetHash, NoteReplica, WireVersion};
use std::{collections::HashMap, sync::Arc, time::Duration};

pub struct FrozenNote {
    pub title: String,
    pub version: WireVersion,
    pub note: NoteReplica,
    pins: HashMap<AssetHash, String>,
    objects: Arc<dyn ObjectStore>,
}

impl FrozenNote {
    /// Only read the exact objects pinned when this version was submitted.
    pub async fn original(&self, hash: AssetHash) -> Result<Arc<Mmap>, RenderError> {
        let key = self.pins.get(&hash).ok_or(RenderError::InvalidOriginal)?;
        let file = self.objects.stream_for_verification(key).await?;
        if file.sha256 != hash {
            return Err(RenderError::InvalidOriginal);
        }
        file.mmap.ok_or(RenderError::InvalidOriginal)
    }
}

#[derive(Debug, thiserror::Error)]
pub enum RenderError {
    #[error("invalid frozen original")]
    InvalidOriginal,
    #[error("render failed: {0}")]
    Render(String),
    #[error(transparent)]
    Storage(#[from] ObjectStoreError),
}

#[async_trait::async_trait]
pub trait Exporter: Send + Sync {
    fn format(&self) -> ExportFormat;
    /// Perform CPU-intensive rendering off the async runtime threads.
    async fn render(&self, input: FrozenNote) -> Result<Bytes, RenderError>;
}

pub async fn run_export_worker(state: Arc<AppState>, renderer: impl Exporter) {
    let poll = Duration::from_millis(state.config.worker_poll_interval_ms.max(25));
    loop {
        match run_export_once(&state, &renderer).await {
            Ok(true) => continue,
            Ok(false) => (),
            Err(error) => tracing::error!(%error,"export worker failed"),
        }
        tokio::time::sleep(poll).await;
    }
}

/// Process one eligible job. Returns false if this format has no work ready.
pub async fn run_export_once(state: &AppState, renderer: &impl Exporter) -> ApiResult<bool> {
    let secs = state.config.worker_lease_secs.max(1);
    let recheck = state.config.late_write_recheck_secs;
    let format = renderer.format();
    let Some(mut task) = state.store.claim_export(format, secs, recheck).await? else {
        return Ok(false);
    };
    let snapshot = std::mem::take(&mut task.snapshot);
    let title = std::mem::take(&mut task.title);
    let pins = std::mem::take(&mut task.pins);
    let version = task.version.to_vv();
    let work = async {
        let note = tokio::task::spawn_blocking(move || {
            NoteReplica::recover_trusted(&snapshot, &version, [], None)
        })
        .await
        .map_err(|e| RenderError::Render(e.to_string()))?
        .map_err(|e| RenderError::Render(e.to_string()))?;
        let body = renderer
            .render(FrozenNote {
                title,
                version: task.version.clone(),
                note,
                pins,
                objects: state.objects.clone(),
            })
            .await?;
        if body.is_empty() {
            return Err(RenderError::Render("empty output".into()));
        }
        tokio::task::spawn_blocking(move || {
            let hash = AssetHash::digest(&body);
            (body, hash)
        })
        .await
        .map_err(|e| RenderError::Render(e.to_string()))
    };
    let heartbeat = async {
        loop {
            tokio::time::sleep(Duration::from_secs(secs as u64) / 3).await;
            if !state.store.renew_export(&task, secs).await? {
                return Ok(true);
            }
        }
    };
    let execute = async {
        let (body, hash) = match work.await {
            Ok(output) => output,
            Err(error) => return Ok(Some(Err(error))),
        };
        // Rendering may outlive the late-write recheck window. Authorize the
        // bounded S3 operation again before starting it, even after a long pause.
        if !state.store.renew_export(&task, secs).await? {
            return Ok(None);
        }
        let size = body.len() as i64;
        let result = state
            .objects
            .put_object(&task.key, body, format.media_type())
            .await
            .map(|_| ExportResult::Published { size, hash })
            .map_err(RenderError::Storage);
        Ok::<_, crate::error::ApiError>(Some(result))
    };
    let Some(outcome) = tokio::select! (
        result = execute => result?,
        lost = heartbeat => return lost,
    ) else {
        return Ok(true);
    };
    let result = outcome.unwrap_or_else(|error| {
        tracing::warn!(job=%task.id,%error,"export attempt failed");
        match error {
            RenderError::Storage(ObjectStoreError::Transient(_))
                if task.attempts < MAX_TASK_ATTEMPTS =>
            {
                ExportResult::Retry("STORAGE_ERROR")
            }
            RenderError::Storage(_) => ExportResult::Failed("STORAGE_ERROR"),
            RenderError::InvalidOriginal => ExportResult::Failed("INVALID_ORIGINAL"),
            RenderError::Render(_) => ExportResult::Failed("RENDER_FAILED"),
        }
    });
    state.store.finish_export(&task, result, recheck).await?;
    Ok(true)
}
