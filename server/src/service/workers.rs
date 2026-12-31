//! Tokio background workers:
//! 1. Concurrent upload merger & verifier (`GetObject` stream -> SHA-256 + anonymous
//!    tempfile read-only `Mmap` -> zero-copy `shared_core::inspect_asset_shared`),
//!    with periodic lease-renewal heartbeat and post-lock `clock_timestamp()` lease fencing.
//! 2. Transactional outbox physical deletion worker (`storage_deletions`) supporting
//!    `recheck_until` late-write re-verification.
//! 3. Periodic TTL, session/token pruning, unreferenced asset auto-GC, and low-frequency
//!    incomplete S3 `ListMultipartUploads` sweeper (never scanning `ListObjectsV2` to delete
//!    durable `assets/`).

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use chrono::{DateTime, Duration as ChronoDuration, Utc};
use shared_core::{Uuid, inspect_asset_shared};
use tokio::task::JoinHandle;

use crate::object_store::ObjectStoreError;
use crate::service::AppState;
use crate::store::{ClaimedDeletionTask, ClaimedUploadTask, DeletionKind};

const MAINTENANCE_INTERVAL: Duration = Duration::from_secs(30);
pub(super) const MAX_TASK_ATTEMPTS: i32 = 5;

pub fn spawn_background_workers(state: Arc<AppState>) -> Vec<JoinHandle<()>> {
    let u_state = Arc::clone(&state);
    let d_state = Arc::clone(&state);
    let m_state = state;

    vec![
        tokio::spawn(upload_worker_loop(u_state)),
        tokio::spawn(deletion_worker_loop(d_state)),
        tokio::spawn(maintenance_loop(m_state)),
    ]
}

async fn upload_worker_loop(state: Arc<AppState>) {
    let poll = Duration::from_millis(state.config.worker_poll_interval_ms.max(25));
    loop {
        let Ok(permit) = state.verify_permits.clone().acquire_owned().await else {
            break;
        };
        let lease_id = Uuid::now_v7();
        let lease_secs = state.config.worker_lease_secs;
        match state.store.claim_upload_task(lease_id, lease_secs).await {
            Ok(Some(task)) => {
                let worker_state = Arc::clone(&state);
                tokio::spawn(async move {
                    handle_claimed_upload(&worker_state, task).await;
                    drop(permit);
                });
            }
            Ok(None) => {
                drop(permit);
                tokio::select! {
                    _ = state.upload_worker_wake.notified() => {}
                    _ = tokio::time::sleep(poll) => {}
                }
            }
            Err(err) => {
                drop(permit);
                tracing::error!(error = %err, "upload worker failed to claim task");
                tokio::time::sleep(poll).await;
            }
        }
    }
}

async fn deletion_worker_loop(state: Arc<AppState>) {
    let poll = Duration::from_millis(state.config.worker_poll_interval_ms.max(25));
    loop {
        if process_one_deletion_task(&state).await {
            continue;
        }
        tokio::select! {
            _ = state.deletion_worker_wake.notified() => {}
            _ = tokio::time::sleep(poll) => {}
        }
    }
}

async fn maintenance_loop(state: Arc<AppState>) {
    loop {
        tokio::time::sleep(MAINTENANCE_INTERVAL).await;
        run_maintenance_cycle(&state, Utc::now()).await;
    }
}

/// Execute one complete maintenance cycle: PostgreSQL TTL/session/upload/auto-GC followed
/// by low-frequency S3 incomplete `ListMultipartUploads` sweeping.
pub async fn run_maintenance_cycle(state: &Arc<AppState>, now: DateTime<Utc>) {
    match state
        .store
        .run_periodic_maintenance(now, state.config.late_write_recheck_secs)
        .await
    {
        Ok(()) => state.deletion_worker_wake.notify_one(),
        Err(err) => tracing::error!(error = %err, "periodic PostgreSQL maintenance failed"),
    }
    sweep_stale_multipart_uploads(state, now).await;
}

// ---------------- Lease Renewal Heartbeat ----------------

struct LeaseHeartbeatGuard {
    lease_lost: Arc<AtomicBool>,
    handle: JoinHandle<()>,
}

impl LeaseHeartbeatGuard {
    fn spawn(state: Arc<AppState>, upload_id: Uuid, lease_id: Uuid, lease_secs: i64) -> Self {
        let lease_lost = Arc::new(AtomicBool::new(false));
        let flag = Arc::clone(&lease_lost);
        let interval_ms = ((lease_secs.max(1) as u64) * 1000 / 3).max(200);
        let period = Duration::from_millis(interval_ms);

        let handle = tokio::spawn(async move {
            loop {
                tokio::time::sleep(period).await;
                match state
                    .store
                    .renew_upload_lease(upload_id, lease_id, lease_secs)
                    .await
                {
                    Ok(true) => {}
                    Ok(false) => {
                        flag.store(true, Ordering::Release);
                        tracing::warn!(%upload_id, %lease_id, "upload worker lost task lease or session ended");
                        break;
                    }
                    Err(err) => {
                        tracing::warn!(
                            error = %err,
                            %upload_id,
                            %lease_id,
                            "transient database error while renewing upload lease"
                        );
                    }
                }
            }
        });

        Self { lease_lost, handle }
    }

    fn is_lease_lost(&self) -> bool {
        self.lease_lost.load(Ordering::Acquire)
    }
}

impl Drop for LeaseHeartbeatGuard {
    fn drop(&mut self) {
        self.handle.abort();
    }
}

// ---------------- Upload Merger & Verifier ----------------

async fn handle_claimed_upload(state: &Arc<AppState>, mut task: ClaimedUploadTask) {
    let lease_secs = state.config.worker_lease_secs;
    let heartbeat =
        LeaseHeartbeatGuard::spawn(Arc::clone(state), task.upload_id, task.lease_id, lease_secs);

    // Phase 1: `completing` -> assemble multipart upload (or probe via `HeadObject` on crash recovery).
    if task.status == "completing" {
        let mut assembled_this_attempt = false;
        if task.part_count > 1 {
            let already_assembled = match state.objects.head_object(&task.staging_object_key).await
            {
                Ok(Some(_)) => true,
                Ok(None) => false,
                Err(err) => {
                    retry_or_fail_upload(state, &task, &err.to_string()).await;
                    return;
                }
            };

            if !already_assembled {
                let Some(ref mpu_id) = task.s3_upload_id else {
                    fail_upload_permanently(
                        state,
                        &task,
                        "INVALID_DATA",
                        "missing multipart upload ID",
                    )
                    .await;
                    return;
                };
                let parts: Vec<(u32, String)> = task
                    .frozen_parts
                    .iter()
                    .map(|p| (p.part_number, p.etag.clone()))
                    .collect();

                match state
                    .objects
                    .complete_multipart_upload(&task.staging_object_key, mpu_id, &parts)
                    .await
                {
                    Ok(_) => {
                        assembled_this_attempt = true;
                    }
                    Err(ObjectStoreError::InvalidMultipart(reason)) => {
                        match state.objects.head_object(&task.staging_object_key).await {
                            Ok(Some(_)) => {}
                            Ok(None) => {
                                fail_upload_permanently(
                                    state,
                                    &task,
                                    "INVALID_DATA",
                                    &format!("S3 rejected multipart manifest: {reason}"),
                                )
                                .await;
                                return;
                            }
                            Err(err) => {
                                retry_or_fail_upload(state, &task, &err.to_string()).await;
                                return;
                            }
                        }
                    }
                    Err(err) => {
                        retry_or_fail_upload(state, &task, &err.to_string()).await;
                        return;
                    }
                }
            }
        }

        match state
            .store
            .advance_upload_to_verifying(task.upload_id, task.lease_id, lease_secs)
            .await
        {
            Ok(true) => {
                task.status = "verifying".into();
                // The current lease starts the first verification attempt.
                task.attempt_count = 1;
            }
            Ok(false) => {
                // If the session was cancelled or expired while `CompleteMultipartUpload` was running,
                // self-report late object cleanup so the newly assembled object cannot linger.
                if assembled_this_attempt {
                    if let Err(err) = state
                        .store
                        .record_late_upload_cleanup(
                            task.user_id,
                            task.upload_id,
                            &task.staging_object_key,
                            DeletionKind::DeleteObject,
                            None,
                            state.config.late_write_recheck_secs,
                        )
                        .await
                    {
                        tracing::error!(
                            error = %err,
                            upload_id = %task.upload_id,
                            "failed to enqueue late CompleteMultipartUpload cleanup"
                        );
                    }
                    state.deletion_worker_wake.notify_one();
                }
                return;
            }
            Err(err) => {
                tracing::error!(
                    error = %err,
                    upload_id = %task.upload_id,
                    "failed to advance upload from completing to verifying"
                );
                return;
            }
        }
    }

    if heartbeat.is_lease_lost() {
        return;
    }

    // Phase 2: `verifying` -> unified single-pass stream into anonymous tempfile + read-only `Mmap`.
    let streamed = match state
        .objects
        .stream_for_verification(&task.staging_object_key)
        .await
    {
        Ok(s) => s,
        Err(ObjectStoreError::NotFound) => {
            fail_upload_permanently(
                state,
                &task,
                "INVALID_DATA",
                "uploaded staging object missing from object storage",
            )
            .await;
            return;
        }
        Err(err) => {
            retry_or_fail_upload(state, &task, &err.to_string()).await;
            return;
        }
    };

    if streamed.size != task.total_size || streamed.sha256 != task.expected_hash {
        fail_upload_permanently(
            state,
            &task,
            "INVALID_DATA",
            "whole-file byte length or SHA-256 mismatch",
        )
        .await;
        return;
    }

    if heartbeat.is_lease_lost() {
        return;
    }

    let Some(mmap) = streamed.mmap else {
        fail_upload_permanently(state, &task, "INVALID_DATA", "empty uploaded asset").await;
        return;
    };

    let Ok(_cpu) = state.cpu_permits.acquire().await else {
        return;
    };
    let declared_type = task.media_type;
    let expected_hash = task.expected_hash;
    let inspect_res = tokio::task::spawn_blocking(move || {
        inspect_asset_shared(declared_type, expected_hash, mmap)
    })
    .await;
    drop(_cpu);

    if heartbeat.is_lease_lost() {
        return;
    }

    let verified_meta = match inspect_res {
        Ok(Ok(meta)) => meta,
        Ok(Err(err)) => {
            fail_upload_permanently(state, &task, "INVALID_ASSET_FORMAT", &err.to_string()).await;
            return;
        }
        Err(err) => {
            retry_or_fail_upload(state, &task, &err.to_string()).await;
            return;
        }
    };

    match state
        .store
        .publish_verified_upload(
            task.user_id,
            task.upload_id,
            task.lease_id,
            &verified_meta,
            state.config.asset_protection_secs,
            state.config.late_write_recheck_secs,
        )
        .await
    {
        Ok(true) => {
            state
                .events
                .notify_asset_ready(task.user_id, task.expected_hash);
            state.deletion_worker_wake.notify_one();
        }
        Ok(false) => {
            tracing::info!(
                upload_id = %task.upload_id,
                "skipping verified upload publish because lease or session state changed"
            );
        }
        Err(err) => {
            tracing::error!(
                error = %err,
                upload_id = %task.upload_id,
                "database error publishing verified upload"
            );
        }
    }
}

async fn fail_upload_permanently(
    state: &Arc<AppState>,
    task: &ClaimedUploadTask,
    code: &str,
    message: &str,
) {
    match state
        .store
        .fail_upload_task(
            task.user_id,
            task.upload_id,
            task.lease_id,
            code,
            message,
            state.config.late_write_recheck_secs,
        )
        .await
    {
        Ok(true) => state.deletion_worker_wake.notify_one(),
        Ok(false) => {}
        Err(err) => {
            tracing::error!(
                error = %err,
                upload_id = %task.upload_id,
                code,
                "failed to persist upload permanent failure"
            );
        }
    }
}

async fn retry_or_fail_upload(state: &Arc<AppState>, task: &ClaimedUploadTask, error: &str) {
    tracing::warn!(
        upload_id = %task.upload_id,
        attempt = task.attempt_count,
        error,
        "transient error during upload verification"
    );
    if task.attempt_count >= MAX_TASK_ATTEMPTS {
        fail_upload_permanently(state, task, "INTERNAL_ERROR", error).await;
    } else {
        let backoff = (1i64 << task.attempt_count.min(4)).min(30);
        if let Err(err) = state
            .store
            .reschedule_upload_task(task.upload_id, task.lease_id, backoff, error)
            .await
        {
            tracing::error!(
                error = %err,
                upload_id = %task.upload_id,
                "failed to reschedule upload verification task"
            );
        }
    }
}

// ---------------- Physical Object Deletion Worker ----------------

async fn process_one_deletion_task(state: &Arc<AppState>) -> bool {
    let lease_id = Uuid::now_v7();
    let lease_secs = state.config.worker_lease_secs;
    let task: ClaimedDeletionTask =
        match state.store.claim_deletion_task(lease_id, lease_secs).await {
            Ok(Some(t)) => t,
            Ok(None) => return false,
            Err(err) => {
                tracing::error!(error = %err, "failed to claim storage deletion task");
                return false;
            }
        };

    let s3_res = match task.kind {
        DeletionKind::DeleteObject => {
            match state.store.is_protected_object_key(&task.object_key).await {
                Ok(true) => Ok(()),
                Ok(false) => state.objects.delete_object(&task.object_key).await,
                Err(err) => {
                    tracing::error!(
                        error = %err,
                        key = %task.object_key,
                        "failed protection check before S3 delete"
                    );
                    return true;
                }
            }
        }
        DeletionKind::AbortMultipart => match task.s3_upload_id.as_deref() {
            Some(mpu_id) => {
                state
                    .objects
                    .abort_multipart_upload(&task.object_key, mpu_id)
                    .await
            }
            None => Ok(()),
        },
    };

    match s3_res {
        Ok(()) => {
            if let Err(err) = state
                .store
                .complete_deletion_task(
                    task.id,
                    task.lease_id,
                    state.config.late_write_recheck_secs,
                )
                .await
            {
                tracing::error!(error = %err, id = %task.id, "failed to mark storage deletion done");
            }
        }
        Err(err) => {
            let backoff = (1i64 << task.attempt_count.min(6)).min(60);
            tracing::warn!(
                error = %err,
                id = %task.id,
                key = %task.object_key,
                attempt = task.attempt_count,
                "S3 deletion failed; rescheduling"
            );
            if let Err(db_err) = state
                .store
                .reschedule_deletion_task(task.id, task.lease_id, backoff, &err.to_string())
                .await
            {
                tracing::error!(error = %db_err, id = %task.id, "failed to reschedule storage deletion");
            }
        }
    }
    true
}

// ---------------- Low-Frequency Incomplete S3 Multipart Sweeper ----------------

async fn sweep_stale_multipart_uploads(state: &Arc<AppState>, now: DateTime<Utc>) {
    let cutoff = now - ChronoDuration::seconds(state.config.orphan_grace_secs.max(0));

    for prefix in ["assets/", "exports/"] {
        match state.objects.list_multipart_uploads(prefix).await {
            Ok(uploads) => {
                for entry in uploads {
                    if entry.initiated.is_some_and(|initiated| initiated > cutoff) {
                        continue;
                    }
                    match state
                        .store
                        .is_active_multipart_upload(&entry.key, &entry.upload_id)
                        .await
                    {
                        Ok(true) => {}
                        Ok(false) => {
                            if let Err(err) = state
                                .objects
                                .abort_multipart_upload(&entry.key, &entry.upload_id)
                                .await
                            {
                                tracing::warn!(
                                    error = %err,
                                    key = %entry.key,
                                    upload_id = %entry.upload_id,
                                    "failed to abort orphaned S3 multipart upload"
                                );
                            }
                        }
                        Err(err) => {
                            tracing::error!(error = %err, "failed to verify multipart upload liveness");
                        }
                    }
                }
            }
            Err(err) => {
                tracing::warn!(error = %err, "S3 ListMultipartUploads sweep failed");
            }
        }
    }
}
