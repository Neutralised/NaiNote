//! Replica sync service (`/workspace/*` and `/docs/{docId}/*`):
//! metadata fast-paths, `Arc`-shared LRU cache with single-fork incremental catch-up,
//! trusted cold recovery, single-fork merge validation, newly-added-note diffing,
//! lock-ordered commit, and coalesced background checkpoint compaction.

use std::sync::Arc;

use bytes::Bytes;
use chrono::{Duration, Utc};
use serde::{Deserialize, Serialize};
use shared_core::{
    NoteReplica, Uuid, VALIDATOR_VERSION, WireVersion, WorkspaceReplica, version_eq, version_leq,
};

use crate::cache::{CachedReplica, CachedReplicaKind, ReplicaCache};
use crate::error::{ApiError, ApiResult};
use crate::service::{AppState, PendingCheckpoint};
use crate::store::{
    CommitPushParams, PushCommitOutcome, ReplicaMeta, ReplicaReadOutcome, ReplicaTarget,
    StoredCheckpoint, StoredUpdate,
};

const MAX_OPTIMISTIC_RETRIES: usize = 8;

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct WorkspaceVersionResponse {
    pub version: WireVersion,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct NoteVersionResponse {
    pub version: WireVersion,
    pub initialized: bool,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PullRequest {
    pub have: WireVersion,
}

pub enum LoadedReplica {
    Workspace {
        meta: ReplicaMeta,
        replica: Arc<WorkspaceReplica>,
        approx_bytes: usize,
    },
    Note {
        meta: ReplicaMeta,
        replica: Option<Arc<NoteReplica>>, // None when `initialized == false`
        approx_bytes: usize,
    },
}

pub async fn get_workspace_version(
    state: &AppState,
    user_id: Uuid,
) -> ApiResult<WorkspaceVersionResponse> {
    let meta = state
        .store
        .get_replica_meta(user_id, ReplicaTarget::Workspace)
        .await?
        .ok_or(ApiError::NotFound)?;
    if meta.paused {
        return Err(ApiError::ReplicaPaused);
    }
    Ok(WorkspaceVersionResponse {
        version: meta.version,
    })
}

pub async fn get_note_version(
    state: &AppState,
    user_id: Uuid,
    doc_id: Uuid,
) -> ApiResult<NoteVersionResponse> {
    let meta = state
        .store
        .get_replica_meta(user_id, ReplicaTarget::Note(doc_id))
        .await?
        .ok_or(ApiError::NotFound)?;
    if meta.purged_at.is_some() {
        return Err(ApiError::DocPurged {
            final_version: meta.version,
        });
    }
    if meta.paused {
        return Err(ApiError::ReplicaPaused);
    }
    Ok(NoteVersionResponse {
        version: meta.version,
        initialized: meta.initialized,
    })
}

pub async fn pull_replica(
    state: &Arc<AppState>,
    user_id: Uuid,
    target: ReplicaTarget,
    have: WireVersion,
) -> ApiResult<Option<Bytes>> {
    let meta = state
        .store
        .get_replica_meta(user_id, target)
        .await?
        .ok_or(ApiError::NotFound)?;
    if meta.purged_at.is_some() {
        return Err(ApiError::DocPurged {
            final_version: meta.version,
        });
    }
    if meta.paused {
        return Err(ApiError::ReplicaPaused);
    }
    if !meta.initialized || meta.version.leq(&have) {
        return Ok(None);
    }

    let have_vv = have.to_vv();
    match load_committed_replica(state, user_id, target).await? {
        LoadedReplica::Workspace { meta, replica, .. } => {
            if version_leq(&replica.version(), &have_vv) || meta.version.leq(&have) {
                return Ok(None);
            }
            let bytes = replica.updates_since(&have_vv)?;
            Ok(Some(Bytes::from(bytes)))
        }
        LoadedReplica::Note { meta, replica, .. } => {
            let Some(replica) = replica else {
                return Ok(None);
            };
            if version_leq(&replica.version(), &have_vv) || meta.version.leq(&have) {
                return Ok(None);
            }
            let bytes = replica.updates_since(&have_vv)?;
            Ok(Some(Bytes::from(bytes)))
        }
    }
}

pub async fn snapshot_replica(
    state: &Arc<AppState>,
    user_id: Uuid,
    target: ReplicaTarget,
) -> ApiResult<Bytes> {
    match load_committed_replica(state, user_id, target).await? {
        LoadedReplica::Workspace { replica, .. } => Ok(Bytes::from(replica.snapshot()?)),
        LoadedReplica::Note { replica, .. } => {
            let Some(replica) = replica else {
                return Err(ApiError::DocNotInitialized);
            };
            Ok(Bytes::from(replica.snapshot()?))
        }
    }
}

pub async fn push_replica(
    state: &Arc<AppState>,
    user_id: Uuid,
    target: ReplicaTarget,
    incoming_bytes: Bytes,
) -> ApiResult<WireVersion> {
    for _ in 0..MAX_OPTIMISTIC_RETRIES {
        let loaded = load_committed_replica(state, user_id, target).await?;
        match loaded {
            LoadedReplica::Workspace {
                meta,
                replica,
                approx_bytes,
            } => {
                let prev_notes = replica.view().live_note_ids();
                let incoming = incoming_bytes.clone();
                let _permit = state
                    .cpu_permits
                    .acquire()
                    .await
                    .map_err(|_| ApiError::Internal("CPU semaphore closed".into()))?;
                let merged_opt = tokio::task::spawn_blocking(move || -> ApiResult<_> {
                    Ok(replica.merge_client_to_fork(&incoming)?)
                })
                .await
                .map_err(|e| ApiError::Internal(format!("merge task failed: {e}")))??;
                drop(_permit);

                let Some(next_ws) = merged_opt else {
                    return Ok(meta.version);
                };

                let next_vv = next_ws.version();
                let next_wire = WireVersion::from_vv(&next_vv)?;
                let newly_added_notes: Vec<Uuid> = next_ws
                    .view()
                    .live_note_ids()
                    .difference(&prev_notes)
                    .copied()
                    .collect();
                let now = Utc::now();
                let protection_until = now + Duration::seconds(state.config.asset_protection_secs);

                let outcome = state
                    .store
                    .commit_replica_push(CommitPushParams {
                        user_id,
                        replica_id: meta.replica_id,
                        target,
                        expected_head_position: meta.head_position,
                        update_bytes: &incoming_bytes,
                        new_version: &next_wire,
                        note_assets: None,
                        discovered_workspace_notes: Some(&newly_added_notes),
                        protection_until,
                        now,
                    })
                    .await?;

                match outcome {
                    PushCommitOutcome::StaleHead => continue,
                    PushCommitOutcome::Committed { new_position } => {
                        let next_arc = Arc::new(next_ws);
                        let new_weight =
                            ReplicaCache::weight_after_delta(approx_bytes, incoming_bytes.len());
                        state.cache.put_if_newer(
                            user_id,
                            meta.replica_id,
                            CachedReplica {
                                position: new_position,
                                version: next_wire.clone(),
                                replica: CachedReplicaKind::Workspace(Arc::clone(&next_arc)),
                                approx_bytes: new_weight,
                            },
                        );
                        state.events.notify_workspace_changed(user_id);
                        maybe_spawn_checkpoint(
                            Arc::clone(state),
                            user_id,
                            meta.replica_id,
                            new_position,
                            next_wire.clone(),
                            CachedReplicaKind::Workspace(next_arc),
                        );
                        return Ok(next_wire);
                    }
                }
            }
            LoadedReplica::Note {
                meta,
                replica,
                approx_bytes,
            } => {
                let ReplicaTarget::Note(expected_doc_id) = target else {
                    unreachable!();
                };
                let incoming = incoming_bytes.clone();
                let _permit = state
                    .cpu_permits
                    .acquire()
                    .await
                    .map_err(|_| ApiError::Internal("CPU semaphore closed".into()))?;
                let merged_opt = tokio::task::spawn_blocking(move || -> ApiResult<_> {
                    match replica {
                        Some(existing) => Ok(existing.merge_to_fork(&incoming)?.map(|next| {
                            // The head-position check at commit protects this comparison.
                            let changed = existing.assets() != next.assets();
                            (next, changed)
                        })),
                        None => {
                            let fresh = NoteReplica::recover(None, [incoming.as_ref()], None)?;
                            if fresh.id() != expected_doc_id {
                                return Err(ApiError::InvalidData(
                                    "note meta.docId does not match path docId".into(),
                                ));
                            }
                            let has_assets = !fresh.assets().is_empty();
                            Ok(Some((fresh, has_assets)))
                        }
                    }
                })
                .await
                .map_err(|e| ApiError::Internal(format!("merge task failed: {e}")))??;
                drop(_permit);

                let Some((next_note, assets_changed)) = merged_opt else {
                    return Ok(meta.version);
                };

                let next_vv = next_note.version();
                let next_wire = WireVersion::from_vv(&next_vv)?;
                let now = Utc::now();
                let protection_until = now + Duration::seconds(state.config.asset_protection_secs);

                let outcome = state
                    .store
                    .commit_replica_push(CommitPushParams {
                        user_id,
                        replica_id: meta.replica_id,
                        target,
                        expected_head_position: meta.head_position,
                        update_bytes: &incoming_bytes,
                        new_version: &next_wire,
                        note_assets: assets_changed.then_some(next_note.assets()),
                        discovered_workspace_notes: None,
                        protection_until,
                        now,
                    })
                    .await?;

                match outcome {
                    PushCommitOutcome::StaleHead => continue,
                    PushCommitOutcome::Committed { new_position } => {
                        let next_arc = Arc::new(next_note);
                        let new_weight = if approx_bytes == 0 {
                            ReplicaCache::weight_for_serialized_bytes(incoming_bytes.len())
                        } else {
                            ReplicaCache::weight_after_delta(approx_bytes, incoming_bytes.len())
                        };
                        state.cache.put_if_newer(
                            user_id,
                            meta.replica_id,
                            CachedReplica {
                                position: new_position,
                                version: next_wire.clone(),
                                replica: CachedReplicaKind::Note(Arc::clone(&next_arc)),
                                approx_bytes: new_weight,
                            },
                        );
                        state.events.notify_note_changed(user_id, expected_doc_id);
                        maybe_spawn_checkpoint(
                            Arc::clone(state),
                            user_id,
                            meta.replica_id,
                            new_position,
                            next_wire.clone(),
                            CachedReplicaKind::Note(next_arc),
                        );
                        return Ok(next_wire);
                    }
                }
            }
        }
    }
    Err(ApiError::VersionChanged)
}

/// Load a committed replica using the bounded in-memory `Arc` LRU cache when valid,
/// catching up incremental tail updates or falling back to `REPEATABLE READ` cold recovery.
pub async fn load_committed_replica(
    state: &Arc<AppState>,
    user_id: Uuid,
    target: ReplicaTarget,
) -> ApiResult<LoadedReplica> {
    let quick_meta = state
        .store
        .get_replica_meta(user_id, target)
        .await?
        .ok_or(ApiError::NotFound)?;
    if quick_meta.purged_at.is_some() {
        state.cache.remove(user_id, quick_meta.replica_id);
        return Err(ApiError::DocPurged {
            final_version: quick_meta.version,
        });
    }
    if quick_meta.paused {
        state.cache.remove(user_id, quick_meta.replica_id);
        return Err(ApiError::ReplicaPaused);
    }
    if !quick_meta.initialized
        && let ReplicaTarget::Note(_) = target
    {
        return Ok(LoadedReplica::Note {
            meta: quick_meta,
            replica: None,
            approx_bytes: 0,
        });
    }

    let cached = state.cache.get(user_id, quick_meta.replica_id);
    if let Some(c) = cached.as_ref()
        && c.position == quick_meta.head_position
        && c.version == quick_meta.version
    {
        return match &c.replica {
            CachedReplicaKind::Workspace(ws) => Ok(LoadedReplica::Workspace {
                meta: quick_meta,
                replica: Arc::clone(ws),
                approx_bytes: c.approx_bytes,
            }),
            CachedReplicaKind::Note(note) => Ok(LoadedReplica::Note {
                meta: quick_meta,
                replica: Some(Arc::clone(note)),
                approx_bytes: c.approx_bytes,
            }),
        };
    }

    let after_pos = cached
        .as_ref()
        .filter(|c| c.position <= quick_meta.head_position)
        .map(|c| c.position);

    let read_outcome = state
        .store
        .read_replica_recovery(user_id, target, after_pos)
        .await?;

    match read_outcome {
        ReplicaReadOutcome::NotFound => Err(ApiError::NotFound),
        ReplicaReadOutcome::Purged { final_version } => {
            state.cache.remove(user_id, quick_meta.replica_id);
            Err(ApiError::DocPurged { final_version })
        }
        ReplicaReadOutcome::Paused => {
            state.cache.remove(user_id, quick_meta.replica_id);
            Err(ApiError::ReplicaPaused)
        }
        ReplicaReadOutcome::Corrupt { replica_id } => {
            state.cache.remove(user_id, replica_id);
            state
                .store
                .pause_corrupt_replica(user_id, replica_id)
                .await?;
            Err(ApiError::ReplicaPaused)
        }
        ReplicaReadOutcome::DeltaFromCache { meta, updates } => {
            if let Some(c) = cached
                && let Ok(caught_up) = catch_up_cached(state, user_id, c, &meta, updates).await
            {
                return Ok(caught_up);
            }
            state.cache.remove(user_id, meta.replica_id);
            full_cold_recover(state, user_id, target).await
        }
        ReplicaReadOutcome::FullRecovery {
            meta,
            checkpoint,
            updates,
        } => recover_from_bundle(state, user_id, target, meta, checkpoint, updates).await,
    }
}

async fn catch_up_cached(
    state: &Arc<AppState>,
    user_id: Uuid,
    cached: CachedReplica,
    meta: &ReplicaMeta,
    updates: Vec<StoredUpdate>,
) -> Result<LoadedReplica, ()> {
    let target_vv = meta.version.to_vv();
    let delta_bytes: usize = updates.iter().map(|u| u.data.len()).sum();
    let new_weight = ReplicaCache::weight_after_delta(cached.approx_bytes, delta_bytes);
    let _permit = state.cpu_permits.acquire().await.map_err(|_| ())?;

    match cached.replica {
        CachedReplicaKind::Workspace(ws_arc) => {
            let ws = tokio::task::spawn_blocking(move || {
                ws_arc
                    .merge_remote_updates_to_fork(updates.iter().map(|u| u.data.as_slice()))
                    .map_err(|_| ())
            })
            .await
            .map_err(|_| ())??;
            if !version_eq(&ws.version(), &target_vv) {
                return Err(());
            }
            let next_arc = Arc::new(ws);
            state.cache.put_if_newer(
                user_id,
                meta.replica_id,
                CachedReplica {
                    position: meta.head_position,
                    version: meta.version.clone(),
                    replica: CachedReplicaKind::Workspace(Arc::clone(&next_arc)),
                    approx_bytes: new_weight,
                },
            );
            Ok(LoadedReplica::Workspace {
                meta: meta.clone(),
                replica: next_arc,
                approx_bytes: new_weight,
            })
        }
        CachedReplicaKind::Note(note_arc) => {
            let note = tokio::task::spawn_blocking(move || {
                note_arc
                    .merge_updates_to_fork(updates.iter().map(|u| u.data.as_slice()))
                    .map_err(|_| ())
            })
            .await
            .map_err(|_| ())??;
            if !version_eq(&note.version(), &target_vv) {
                return Err(());
            }
            let next_arc = Arc::new(note);
            state.cache.put_if_newer(
                user_id,
                meta.replica_id,
                CachedReplica {
                    position: meta.head_position,
                    version: meta.version.clone(),
                    replica: CachedReplicaKind::Note(Arc::clone(&next_arc)),
                    approx_bytes: new_weight,
                },
            );
            Ok(LoadedReplica::Note {
                meta: meta.clone(),
                replica: Some(next_arc),
                approx_bytes: new_weight,
            })
        }
    }
}

async fn full_cold_recover(
    state: &Arc<AppState>,
    user_id: Uuid,
    target: ReplicaTarget,
) -> ApiResult<LoadedReplica> {
    match state
        .store
        .read_replica_recovery(user_id, target, None)
        .await?
    {
        ReplicaReadOutcome::NotFound => Err(ApiError::NotFound),
        ReplicaReadOutcome::Purged { final_version } => Err(ApiError::DocPurged { final_version }),
        ReplicaReadOutcome::Paused => Err(ApiError::ReplicaPaused),
        ReplicaReadOutcome::Corrupt { replica_id } => {
            state
                .store
                .pause_corrupt_replica(user_id, replica_id)
                .await?;
            Err(ApiError::ReplicaPaused)
        }
        ReplicaReadOutcome::DeltaFromCache { .. } => Err(ApiError::Internal(
            "unexpected delta on full recovery".into(),
        )),
        ReplicaReadOutcome::FullRecovery {
            meta,
            checkpoint,
            updates,
        } => recover_from_bundle(state, user_id, target, meta, checkpoint, updates).await,
    }
}

async fn recover_from_bundle(
    state: &Arc<AppState>,
    user_id: Uuid,
    target: ReplicaTarget,
    meta: ReplicaMeta,
    checkpoint: Option<StoredCheckpoint>,
    updates: Vec<StoredUpdate>,
) -> ApiResult<LoadedReplica> {
    if !meta.initialized
        && let ReplicaTarget::Note(_) = target
    {
        return Ok(LoadedReplica::Note {
            meta,
            replica: None,
            approx_bytes: 0,
        });
    }

    let serialized_bytes: usize = checkpoint.as_ref().map_or(0, |c| c.data.len())
        + updates.iter().map(|u| u.data.len()).sum::<usize>();
    let weight = ReplicaCache::weight_for_serialized_bytes(serialized_bytes);
    let expected_vv = meta.version.to_vv();

    let _permit = state
        .cpu_permits
        .acquire()
        .await
        .map_err(|_| ApiError::Internal("CPU semaphore closed".into()))?;

    match target {
        ReplicaTarget::Workspace => {
            let recovered = tokio::task::spawn_blocking(move || -> shared_core::Result<_> {
                let slices: Vec<&[u8]> = updates.iter().map(|u| u.data.as_slice()).collect();
                match checkpoint {
                    Some(ckpt) if ckpt.validator_version == WorkspaceReplica::VALIDATOR_VERSION => {
                        WorkspaceReplica::recover_trusted(
                            &ckpt.data,
                            &ckpt.version.to_vv(),
                            slices,
                            None,
                        )
                    }
                    Some(ckpt) => WorkspaceReplica::recover(Some(&ckpt.data), slices, None),
                    None => WorkspaceReplica::recover(None, slices, None),
                }
            })
            .await
            .map_err(|e| ApiError::Internal(format!("recovery join error: {e}")))?;

            let ws = match recovered {
                Ok(ws) if version_eq(&ws.version(), &expected_vv) => Arc::new(ws),
                _ => {
                    state
                        .store
                        .pause_corrupt_replica(user_id, meta.replica_id)
                        .await?;
                    return Err(ApiError::ReplicaPaused);
                }
            };

            state.cache.put_if_newer(
                user_id,
                meta.replica_id,
                CachedReplica {
                    position: meta.head_position,
                    version: meta.version.clone(),
                    replica: CachedReplicaKind::Workspace(Arc::clone(&ws)),
                    approx_bytes: weight,
                },
            );
            Ok(LoadedReplica::Workspace {
                meta,
                replica: ws,
                approx_bytes: weight,
            })
        }
        ReplicaTarget::Note(expected_doc_id) => {
            let recovered = tokio::task::spawn_blocking(move || -> shared_core::Result<_> {
                let slices: Vec<&[u8]> = updates.iter().map(|u| u.data.as_slice()).collect();
                match checkpoint {
                    Some(ckpt) if ckpt.validator_version == NoteReplica::VALIDATOR_VERSION => {
                        NoteReplica::recover_trusted(
                            &ckpt.data,
                            &ckpt.version.to_vv(),
                            slices,
                            None,
                        )
                    }
                    Some(ckpt) => NoteReplica::recover(Some(&ckpt.data), slices, None),
                    None => NoteReplica::recover(None, slices, None),
                }
            })
            .await
            .map_err(|e| ApiError::Internal(format!("recovery join error: {e}")))?;

            let note = match recovered {
                Ok(n) if n.id() == expected_doc_id && version_eq(&n.version(), &expected_vv) => {
                    Arc::new(n)
                }
                _ => {
                    state
                        .store
                        .pause_corrupt_replica(user_id, meta.replica_id)
                        .await?;
                    return Err(ApiError::ReplicaPaused);
                }
            };

            state.cache.put_if_newer(
                user_id,
                meta.replica_id,
                CachedReplica {
                    position: meta.head_position,
                    version: meta.version.clone(),
                    replica: CachedReplicaKind::Note(Arc::clone(&note)),
                    approx_bytes: weight,
                },
            );
            Ok(LoadedReplica::Note {
                meta,
                replica: Some(note),
                approx_bytes: weight,
            })
        }
    }
}

/// Coalesce background checkpoint exports per `replica_id` so bursts of updates while
/// `cpu_permits` is saturated retain at most one latest `Arc` snapshot candidate per replica.
pub(crate) fn maybe_spawn_checkpoint(
    state: Arc<AppState>,
    user_id: Uuid,
    replica_id: Uuid,
    position: i64,
    version: WireVersion,
    replica: CachedReplicaKind,
) {
    let interval = state.config.checkpoint_interval_updates;
    if interval <= 0 || position % interval != 0 {
        return;
    }

    let candidate = PendingCheckpoint {
        user_id,
        position,
        version,
        replica,
    };

    {
        let mut map = state.pending_checkpoints.lock().unwrap();
        if let Some(slot) = map.get_mut(&replica_id) {
            if slot
                .as_ref()
                .is_none_or(|existing| position > existing.position)
            {
                *slot = Some(candidate);
            }
            return;
        }
        map.insert(replica_id, None);
    }

    tokio::spawn(async move {
        let mut current = candidate;
        loop {
            run_single_checkpoint(&state, replica_id, current).await;

            let next = {
                let mut map = state.pending_checkpoints.lock().unwrap();
                match map.get_mut(&replica_id).and_then(Option::take) {
                    Some(queued) => Some(queued),
                    None => {
                        map.remove(&replica_id);
                        None
                    }
                }
            };

            match next {
                Some(queued) => current = queued,
                None => break,
            }
        }
    });
}

async fn run_single_checkpoint(state: &Arc<AppState>, replica_id: Uuid, job: PendingCheckpoint) {
    let Ok(_permit) = state.cpu_permits.acquire().await else {
        return;
    };
    let replica = job.replica;
    let exported = tokio::task::spawn_blocking(move || match replica {
        CachedReplicaKind::Workspace(ws) => ws.snapshot(),
        CachedReplicaKind::Note(note) => note.snapshot(),
    })
    .await;
    drop(_permit);

    match exported {
        Ok(Ok(snapshot_bytes)) => {
            match state
                .store
                .save_checkpoint(
                    replica_id,
                    job.position,
                    &job.version,
                    VALIDATOR_VERSION,
                    &snapshot_bytes,
                )
                .await
            {
                Ok(true) => {
                    state.cache.refresh_weight_at_position(
                        job.user_id,
                        replica_id,
                        job.position,
                        snapshot_bytes.len(),
                    );
                }
                Ok(false) => {}
                Err(err) => {
                    tracing::error!(
                        error = %err,
                        %replica_id,
                        position = job.position,
                        "failed to persist replica checkpoint"
                    );
                }
            }
        }
        Ok(Err(err)) => {
            tracing::error!(error = %err, %replica_id, "failed to export replica checkpoint");
        }
        Err(err) => {
            tracing::error!(error = %err, %replica_id, "checkpoint export task panicked");
        }
    }
}
