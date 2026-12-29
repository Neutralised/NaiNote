//! One cancellable polling loop per installed format. Only a renderer for that
//! format may claim its jobs. Dropping the loop also stops its lease renewals.
use crate::{
    error::ApiResult,
    object_store::{ObjectStore, ObjectStoreError},
    service::{AppState, workers::MAX_TASK_ATTEMPTS},
    store::{ExportAttempt, ExportFormat, ExportResult},
};
use memmap2::Mmap;
use sha2::{Digest, Sha256};
use shared_core::{AssetHash, NoteReplica, WireVersion};
use shared_export::Projection;
use std::{
    collections::HashMap,
    fs::File,
    io::{Read, Seek},
    sync::Arc,
    time::Duration,
};

use tokio::sync::Semaphore;

// The blocking job owns the permit so cancellation cannot release it while
// the thread is still working. Async storage waits never occupy a CPU slot.
async fn run_cpu<T: Send + 'static>(
    permits: Arc<Semaphore>,
    work: impl FnOnce() -> Result<T, RenderError> + Send + 'static,
) -> Result<T, RenderError> {
    let permit = permits
        .acquire_owned()
        .await
        .map_err(|e| RenderError::Render(e.to_string()))?;
    tokio::task::spawn_blocking(move || {
        let _permit = permit;
        work()
    })
    .await
    .map_err(|e| RenderError::Render(e.to_string()))?
}

pub struct FrozenNote {
    cpu_permits: Arc<Semaphore>,
    pub title: String,
    pub version: WireVersion,
    pub note: NoteReplica,
    pins: HashMap<AssetHash, String>,
    objects: Arc<dyn ObjectStore>,
}

impl From<shared_export::Error> for RenderError {
    fn from(e: shared_export::Error) -> Self {
        match e {
            shared_export::Error::InvalidOriginal => Self::InvalidOriginal,
            shared_export::Error::Output(e) => Self::Output(e),
            other => RenderError::Render(other.to_string()),
        }
    }
}
impl FrozenNote {
    pub(super) fn project(&self) -> Result<Projection, RenderError> {
        Ok(Projection::new(
            self.note
                .export_view()
                .map_err(|e| RenderError::Render(e.to_string()))?,
        )?)
    }

    /// After fetching originals, render the frozen input on the bounded blocking pool.
    pub async fn render_blocking<T: Send + 'static>(
        self,
        render: impl FnOnce(Self) -> Result<T, RenderError> + Send + 'static,
    ) -> Result<T, RenderError> {
        run_cpu(self.cpu_permits.clone(), move || render(self)).await
    }

    /// Process one resource at a time without keeping all original files open.
    pub(super) async fn compute<T: Send + 'static>(
        &self,
        work: impl FnOnce() -> Result<T, RenderError> + Send + 'static,
    ) -> Result<T, RenderError> {
        run_cpu(self.cpu_permits.clone(), work).await
    }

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
    Database(#[from] crate::error::ApiError),
    #[error(transparent)]
    Output(#[from] std::io::Error),
    #[error(transparent)]
    Storage(#[from] ObjectStoreError),
}

#[async_trait::async_trait]
pub trait Exporter: Send + Sync {
    fn format(&self) -> ExportFormat;
    /// Write the finished artifact to an anonymous, seekable temporary file.
    /// Fetch originals asynchronously, then use [`FrozenNote::render_blocking`] for rendering.
    async fn render(&self, input: FrozenNote) -> Result<File, RenderError>;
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
    let Some(mut task) = state
        .store
        .claim_export(format, secs, recheck, MAX_TASK_ATTEMPTS)
        .await?
    else {
        return Ok(false);
    };
    let snapshot = std::mem::take(&mut task.snapshot);
    let title = std::mem::take(&mut task.title);
    let pins = std::mem::take(&mut task.pins);
    let version = task.version.to_vv();
    let render = async {
        let note = run_cpu(state.cpu_permits.clone(), move || {
            NoteReplica::recover_trusted(&snapshot, &version, [], None)
                .map_err(|e| RenderError::Render(e.to_string()))
        })
        .await?;
        renderer
            .render(FrozenNote {
                cpu_permits: state.cpu_permits.clone(),
                title,
                version: task.version.clone(),
                note,
                pins,
                objects: state.objects.clone(),
            })
            .await
    };
    let heartbeat = async {
        let lease = Duration::from_secs(secs as u64);
        // Allow transient errors, but don't keep rendering through a database
        // outage longer than a lease. Only the database can confirm ownership.
        loop {
            let renew = async {
                loop {
                    tokio::time::sleep(lease / 3).await;
                    match state.store.renew_export(&task, secs).await {
                        Ok(owned) => return owned,
                        Err(error) => tracing::warn!(job=%task.id,%error,"export heartbeat failed"),
                    }
                }
            };
            if !matches!(tokio::time::timeout(lease, renew).await, Ok(true)) {
                break;
            }
        }
    };
    tokio::pin!(heartbeat);
    let rendered = tokio::select! {
        result = render => result,
        () = &mut heartbeat => return Ok(true),
    };
    let outcome = match rendered {
        Err(error) => Err(error),
        Ok(file) => upload(state, &task, format, file, secs, heartbeat).await,
    };
    let result = match outcome {
        Ok(None) => return Ok(true),
        Ok(Some(result)) => result,
        Err(error) => {
            tracing::warn!(job=%task.id,%error,"export attempt failed");
            match error {
                RenderError::Storage(ObjectStoreError::Transient(_))
                    if task.attempts < MAX_TASK_ATTEMPTS =>
                {
                    ExportResult::Retry
                }
                RenderError::Storage(_) => ExportResult::Failed("STORAGE_ERROR"),
                RenderError::InvalidOriginal => ExportResult::Failed("INVALID_ORIGINAL"),
                RenderError::Render(_) => ExportResult::Failed("RENDER_FAILED"),
                RenderError::Output(_) => ExportResult::Failed("OUTPUT_ERROR"),
                RenderError::Database(error) => return Err(error),
            }
        }
    };
    state.store.finish_export(&task, result, recheck).await?;
    Ok(true)
}

/// Read and hash the same bounded chunk that goes to S3. The final PUT or
/// multipart completion is the only operation that makes an object visible.
async fn upload(
    state: &AppState,
    task: &ExportAttempt,
    format: ExportFormat,
    mut file: File,
    secs: i64,
    mut heartbeat: impl Future<Output = ()> + Unpin,
) -> Result<Option<ExportResult>, RenderError> {
    let size = file.metadata()?.len();
    if size == 0 || size > 10_000 * shared_core::DEFAULT_PART_SIZE {
        return Err(RenderError::Render("invalid export length".into()));
    }
    file.rewind()?;
    let key = &task.key;
    let objects = &state.objects;
    let part_size = shared_core::DEFAULT_PART_SIZE;
    let mut multipart = None;
    let transfer = async {
        if size > part_size {
            if !state.store.renew_export(task, secs).await? {
                return Ok(None);
            }
            // Even on lease loss we need the returned ID to abort the upload.
            let create = objects.create_multipart_upload(key, format.media_type());
            tokio::pin!(create);
            tokio::select! {
                id = &mut create => multipart = Some(id?),
                () = &mut heartbeat => {
                    multipart = create.await.ok();
                    return Ok(None);
                }
            }
        }
        let prepare = async {
            let mut hash = Sha256::new();
            let mut parts = Vec::new();
            let mut remaining = size;
            let mut single = None;
            while remaining > 0 {
                let count = remaining.min(part_size);
                let (next, digest, data) = run_cpu(state.cpu_permits.clone(), move || {
                    let mut data = vec![0; count as usize];
                    file.read_exact(&mut data)?;
                    hash.update(&data);
                    Ok((file, hash, bytes::Bytes::from(data)))
                })
                .await?;
                file = next;
                hash = digest;
                remaining -= count;
                if let Some(id) = &multipart {
                    let number = parts.len() as u32 + 1;
                    let etag = objects.upload_part(key, id, number, data).await?;
                    parts.push((number, etag));
                } else {
                    single = Some(data);
                }
            }
            if !state.store.renew_export(task, secs).await? {
                return Ok(None);
            }
            Ok::<_, RenderError>(Some((hash, parts, single)))
        };
        let prepared = tokio::select! {
            result = prepare => result?,
            () = &mut heartbeat => return Ok(None),
        };
        let Some((hash, parts, single)) = prepared else {
            return Ok(None);
        };
        // An issued final write may become visible even after the last cleanup
        // recheck. Await that same request and let finish_export fence it.
        let write = async {
            if let Some(data) = single {
                objects.put_object(key, data, format.media_type()).await
            } else {
                objects
                    .complete_multipart_upload(key, multipart.as_deref().unwrap(), &parts)
                    .await
            }
        };
        tokio::pin!(write);
        tokio::select! {
            result = &mut write => result?,
            () = &mut heartbeat => write.await?,
        };
        Ok(Some(ExportResult::Published {
            size: size as i64,
            hash: AssetHash::from_bytes(hash.finalize().into()),
        }))
    }
    .await;
    if !matches!(transfer, Ok(Some(_)))
        && let Some(id) = multipart
        && let Err(error) = objects.abort_multipart_upload(key, &id).await
    {
        tracing::warn!(%error,job=%task.id,"deferred incomplete export to multipart sweep");
    }
    transfer
}
