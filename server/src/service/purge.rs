//! Recycle-bin permanent deletion (`POST /api/v1/workspace/purge`):
//! verifies subtree membership and individual note versions, writes permanent
//! `purged = true` markers using an unused server `PeerID`, seals purged notes
//! (`410 DOC_PURGED`), extends 24h protection on newly unreferenced assets,
//! and re-checks idempotency if a concurrent sibling request committed first.

use std::collections::BTreeMap;
use std::sync::Arc;

use chrono::{Duration, Utc};
use serde::Deserialize;
use serde_json::{Value as JsonValue, json};
use shared_core::{AssetHash, PurgeMember, Uuid, WireVersion};

use crate::cache::{CachedReplica, CachedReplicaKind, ReplicaCache};
use crate::error::{ApiError, ApiResult};
use crate::service::AppState;
use crate::service::replicas::{LoadedReplica, load_committed_replica, maybe_spawn_checkpoint};
use crate::store::{IdempotentCommit, PurgeCommitOutcome, PurgeWorkspaceParams, ReplicaTarget};

const MAX_PURGE_RETRIES: usize = 8;

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PurgeWorkspaceRequest {
    pub request_id: String,
    pub target_id: Uuid,
    pub workspace_version: WireVersion,
    pub members: Vec<PurgeMember>,
}

pub async fn purge_workspace(
    state: &Arc<AppState>,
    user_id: Uuid,
    req: PurgeWorkspaceRequest,
) -> ApiResult<(u16, JsonValue)> {
    let request_id = super::parse_request_id(&req.request_id)?;
    shared_core::require_v7(req.target_id)?;

    let mut sorted_members = req.members.clone();
    sorted_members.sort_by_key(|m| m.id);
    let canonical = serde_json::to_vec(&json!({
        "op": "workspace_purge",
        "targetId": req.target_id,
        "workspaceVersion": &req.workspace_version,
        "members": &sorted_members,
    }))
    .map_err(|e| ApiError::Internal(e.to_string()))?;
    let request_hash = AssetHash::digest(&canonical);

    if let Some((status_code, body)) = state
        .store
        .check_idempotency(
            user_id,
            request_id,
            "workspace_purge",
            request_hash,
            Utc::now(),
        )
        .await?
    {
        return Ok((status_code, body));
    }

    let attempt_res = execute_purge_attempts(
        state,
        user_id,
        request_id,
        request_hash,
        req.target_id,
        &sorted_members,
    )
    .await;

    // If a concurrent request with the same `(user_id, request_id)` committed after our initial
    // read-only check, `plan_purge` or `commit_workspace_purge` sees the already-purged target
    // and reports `VersionChanged`. Re-check `idempotency_keys` before returning `409`!
    if matches!(attempt_res, Err(ApiError::VersionChanged))
        && let Some((status_code, body)) = state
            .store
            .check_idempotency(
                user_id,
                request_id,
                "workspace_purge",
                request_hash,
                Utc::now(),
            )
            .await?
    {
        return Ok((status_code, body));
    }

    attempt_res
}

async fn execute_purge_attempts(
    state: &Arc<AppState>,
    user_id: Uuid,
    request_id: &str,
    request_hash: AssetHash,
    target_id: Uuid,
    sorted_members: &[PurgeMember],
) -> ApiResult<(u16, JsonValue)> {
    for _ in 0..MAX_PURGE_RETRIES {
        let LoadedReplica::Workspace {
            meta: ws_meta,
            replica: ws_arc,
            approx_bytes,
        } = load_committed_replica(state, user_id, ReplicaTarget::Workspace).await?
        else {
            unreachable!();
        };

        let members_for_plan = sorted_members.to_vec();
        let _permit = state
            .cpu_permits
            .acquire()
            .await
            .map_err(|_| ApiError::Internal("CPU semaphore closed".into()))?;
        let plan =
            tokio::task::spawn_blocking(move || ws_arc.plan_purge(target_id, &members_for_plan))
                .await
                .map_err(|e| ApiError::Internal(format!("purge planner join error: {e}")))??;
        drop(_permit);

        let new_ws_wire = WireVersion::from_vv(&plan.updated_workspace.version())?;
        let mut expected_note_versions = BTreeMap::new();
        for (doc_id, vv) in &plan.note_versions {
            expected_note_versions.insert(*doc_id, WireVersion::from_vv(vv)?);
        }

        let purged_ids: Vec<Uuid> = sorted_members.iter().map(|m| m.id).collect();
        let response_body = json!({
            "workspaceVersion": &new_ws_wire,
            "purgedIds": purged_ids,
        });

        let now = Utc::now();
        let idempotency_expires = now + Duration::days(state.config.idempotency_retention_days);
        let protection_until = now + Duration::seconds(state.config.asset_protection_secs);

        let mut note_replica_ids = Vec::with_capacity(expected_note_versions.len());
        for &doc_id in expected_note_versions.keys() {
            if let Some(m) = state
                .store
                .get_replica_meta(user_id, ReplicaTarget::Note(doc_id))
                .await?
            {
                note_replica_ids.push(m.replica_id);
            }
        }

        let outcome = state
            .store
            .commit_workspace_purge(PurgeWorkspaceParams {
                user_id,
                request_id,
                request_hash,
                workspace_replica_id: ws_meta.replica_id,
                expected_workspace_position: ws_meta.head_position,
                workspace_update: &plan.workspace_update,
                new_workspace_version: &new_ws_wire,
                expected_note_versions: &expected_note_versions,
                response_body: &response_body,
                idempotency_expires_at: idempotency_expires,
                protection_until,
                recheck_window_secs: state.config.late_write_recheck_secs,
                now,
            })
            .await?;

        match outcome {
            IdempotentCommit::Replay { status_code, body } => return Ok((status_code, body)),
            IdempotentCommit::Executed(PurgeCommitOutcome::StaleWorkspace) => continue,
            IdempotentCommit::Executed(PurgeCommitOutcome::Committed) => {
                state.deletion_worker_wake.notify_one();
                for rep_id in note_replica_ids {
                    state.cache.remove(user_id, rep_id);
                }
                let new_pos = ws_meta.head_position + 1;
                let updated_arc = Arc::new(plan.updated_workspace);
                let new_weight =
                    ReplicaCache::weight_after_delta(approx_bytes, plan.workspace_update.len());
                state.cache.put_if_newer(
                    user_id,
                    ws_meta.replica_id,
                    CachedReplica {
                        position: new_pos,
                        version: new_ws_wire.clone(),
                        replica: CachedReplicaKind::Workspace(Arc::clone(&updated_arc)),
                        approx_bytes: new_weight,
                    },
                );
                state.events.notify_workspace_changed(user_id);
                maybe_spawn_checkpoint(
                    Arc::clone(state),
                    user_id,
                    ws_meta.replica_id,
                    new_pos,
                    new_ws_wire,
                    CachedReplicaKind::Workspace(updated_arc),
                );
                return Ok((200, response_body));
            }
        }
    }

    Err(ApiError::VersionChanged)
}
