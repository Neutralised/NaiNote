//! Application state, resource concurrency limits, and service sub-modules.

pub mod exports;
pub mod purge;
pub mod replicas;
pub mod uploads;
pub mod workers;

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use shared_core::{DEFAULT_PART_SIZE, Uuid, WireVersion};
use tokio::sync::{Notify, Semaphore};

use crate::cache::{CachedReplicaKind, ReplicaCache};
use crate::error::{ApiError, ApiResult};
use crate::object_store::{DEFAULT_S3_OPERATION_TIMEOUT_SECS, ObjectStore};
use crate::store::PgStore;
use crate::ws::EventHub;

fn parse_request_id(raw: &str) -> ApiResult<&str> {
    let id = raw.trim();
    if id.is_empty() || id.len() > 128 || id.contains('\0') {
        return Err(ApiError::InvalidData("requestId".into()));
    }
    Ok(id)
}

#[derive(Clone, Debug)]
pub struct ServerConfig {
    pub web_origin: String,
    pub cookie_secure: bool,
    pub access_token_ttl_secs: i64,
    pub session_ttl_secs: i64,
    pub max_replica_push_bytes: usize,
    pub upload_part_size: u64,
    pub upload_ttl_secs: i64,
    pub export_ttl_secs: u32,
    pub part_lease_secs: i64,
    pub worker_lease_secs: i64,
    pub late_write_recheck_secs: i64,
    pub worker_poll_interval_ms: u64,
    pub presign_ttl_secs: u64,
    pub asset_protection_secs: i64,
    pub orphan_grace_secs: i64,
    pub idempotency_retention_days: i64,
    pub checkpoint_interval_updates: i64,
    pub max_inflight_part_uploads: usize,
    pub max_concurrent_verifications: usize,
    pub max_concurrent_cpu_jobs: usize,
    pub replica_cache_bytes: usize,
}

impl Default for ServerConfig {
    fn default() -> Self {
        Self::for_s3_timeout(DEFAULT_S3_OPERATION_TIMEOUT_SECS)
    }
}

impl ServerConfig {
    pub fn for_s3_timeout(timeout: u32) -> Self {
        let timeout_secs = i64::from(timeout);
        Self {
            web_origin: "http://localhost:5173".into(),
            cookie_secure: true,
            access_token_ttl_secs: 15 * 60,           // 15 minutes
            session_ttl_secs: 30 * 24 * 3600,         // 30 days
            max_replica_push_bytes: 32 * 1024 * 1024, // 32 MiB (`413 UPDATE_TOO_LARGE`)
            upload_part_size: DEFAULT_PART_SIZE,      // 8 MiB
            upload_ttl_secs: 24 * 3600,               // 24 hours
            export_ttl_secs: 24 * 3600,               // maximum time queued or running
            part_lease_secs: (timeout_secs + 15).max(60),
            worker_lease_secs: 120,
            // Keep a second deletion pass beyond the configured S3 operation timeout.
            late_write_recheck_secs: (timeout_secs * 2).max(90),
            worker_poll_interval_ms: 1000,
            presign_ttl_secs: 300,            // 5 minutes
            asset_protection_secs: 24 * 3600, // 24 hours
            orphan_grace_secs: 15 * 60,       // 15 minutes grace before S3 MPU sweep
            idempotency_retention_days: 30,   // 30 days
            checkpoint_interval_updates: 32,
            max_inflight_part_uploads: 32,
            max_concurrent_verifications: 4,
            max_concurrent_cpu_jobs: 4,
            replica_cache_bytes: 64 * 1024 * 1024, // 64 MiB
        }
    }
}

pub(crate) struct PendingCheckpoint {
    pub user_id: Uuid,
    pub position: i64,
    pub version: WireVersion,
    pub replica: CachedReplicaKind,
}

pub struct AppState {
    pub config: ServerConfig,
    pub store: PgStore,
    pub objects: Arc<dyn ObjectStore>,
    pub cache: ReplicaCache,
    pub events: EventHub,
    pub part_upload_permits: Arc<Semaphore>,
    pub verify_permits: Arc<Semaphore>,
    pub cpu_permits: Arc<Semaphore>,
    pub upload_worker_wake: Notify,
    pub deletion_worker_wake: Notify,
    pub(crate) pending_checkpoints: Mutex<HashMap<Uuid, Option<PendingCheckpoint>>>,
}

impl AppState {
    pub fn new(config: ServerConfig, store: PgStore, objects: Arc<dyn ObjectStore>) -> Arc<Self> {
        let cache = ReplicaCache::new(config.replica_cache_bytes);
        let part_upload_permits = Arc::new(Semaphore::new(config.max_inflight_part_uploads.max(1)));
        let verify_permits = Arc::new(Semaphore::new(config.max_concurrent_verifications.max(1)));
        let cpu_permits = Arc::new(Semaphore::new(config.max_concurrent_cpu_jobs.max(1)));
        Arc::new(Self {
            config,
            store,
            objects,
            cache,
            events: EventHub::new(),
            part_upload_permits,
            verify_permits,
            cpu_permits,
            upload_worker_wake: Notify::new(),
            deletion_worker_wake: Notify::new(),
            pending_checkpoints: Mutex::new(HashMap::new()),
        })
    }
}
