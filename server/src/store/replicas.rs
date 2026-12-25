//! PostgreSQL replica storage: metadata lookups, `REPEATABLE READ READ ONLY`
//! recovery bundles, optimistic-concurrency push commits, checkpoints, and workspace purge.

use chrono::DateTime;
use chrono::Utc;
use serde_json::Value as JsonValue;
use shared_core::{AssetHash, Uuid, WireVersion};
use sqlx::{Postgres, Transaction};

use crate::error::{ApiError, ApiResult};
use crate::store::{
    CommitPushParams, IdempotentCommit, PgStore, PurgeCommitOutcome, PurgeWorkspaceParams,
    PushCommitOutcome, ReplicaMeta, ReplicaReadOutcome, ReplicaTarget, StoredCheckpoint,
    StoredUpdate, extend_protection_for_newly_unreferenced_tx, lock_user_exclusive,
    lock_user_shared, lookup_idempotency_tx, parse_hash_bytes, parse_wire_version,
    save_idempotency_tx,
};

type ReplicaRow = (Uuid, bool, bool, i64, JsonValue, Option<DateTime<Utc>>);

impl PgStore {
    pub async fn get_replica_meta(
        &self,
        user_id: Uuid,
        target: ReplicaTarget,
    ) -> ApiResult<Option<ReplicaMeta>> {
        let row: Option<ReplicaRow> = match target {
            ReplicaTarget::Workspace => {
                sqlx::query_as(
                    "SELECT id, initialized, paused, head_position, version, purged_at \
                     FROM replicas \
                     WHERE user_id = $1 AND kind = 'workspace'",
                )
                .bind(user_id)
                .fetch_optional(&self.pool)
                .await?
            }
            ReplicaTarget::Note(doc_id) => {
                sqlx::query_as(
                    "SELECT id, initialized, paused, head_position, version, purged_at \
                     FROM replicas \
                     WHERE user_id = $1 AND kind = 'note' AND doc_id = $2",
                )
                .bind(user_id)
                .bind(doc_id)
                .fetch_optional(&self.pool)
                .await?
            }
        };

        row.map(decode_replica_meta).transpose()
    }

    pub async fn read_replica_recovery(
        &self,
        user_id: Uuid,
        target: ReplicaTarget,
        after_cached_position: Option<i64>,
    ) -> ApiResult<ReplicaReadOutcome> {
        let mut tx = self.pool.begin().await?;
        sqlx::query("SET TRANSACTION ISOLATION LEVEL REPEATABLE READ READ ONLY")
            .execute(&mut *tx)
            .await?;

        let row: Option<ReplicaRow> = match target {
            ReplicaTarget::Workspace => {
                sqlx::query_as(
                    "SELECT id, initialized, paused, head_position, version, purged_at \
                     FROM replicas \
                     WHERE user_id = $1 AND kind = 'workspace'",
                )
                .bind(user_id)
                .fetch_optional(&mut *tx)
                .await?
            }
            ReplicaTarget::Note(doc_id) => {
                sqlx::query_as(
                    "SELECT id, initialized, paused, head_position, version, purged_at \
                     FROM replicas \
                     WHERE user_id = $1 AND kind = 'note' AND doc_id = $2",
                )
                .bind(user_id)
                .bind(doc_id)
                .fetch_optional(&mut *tx)
                .await?
            }
        };

        let Some(raw_meta) = row else {
            return Ok(ReplicaReadOutcome::NotFound);
        };
        let meta = decode_replica_meta(raw_meta)?;

        if meta.purged_at.is_some() {
            return Ok(ReplicaReadOutcome::Purged {
                final_version: meta.version,
            });
        }
        if meta.paused {
            return Ok(ReplicaReadOutcome::Paused);
        }
        if !meta.initialized {
            return Ok(ReplicaReadOutcome::FullRecovery {
                meta,
                checkpoint: None,
                updates: Vec::new(),
            });
        }

        if let Some(after_pos) = after_cached_position
            && after_pos >= 0
            && after_pos <= meta.head_position
            && let Some(delta) =
                try_read_contiguous_updates(&mut tx, meta.replica_id, after_pos, meta.head_position)
                    .await?
        {
            match delta {
                Ok(updates) => {
                    return Ok(ReplicaReadOutcome::DeltaFromCache { meta, updates });
                }
                Err(()) => {
                    return Ok(ReplicaReadOutcome::Corrupt {
                        replica_id: meta.replica_id,
                    });
                }
            }
        }
        // If tail updates were compacted by a newer checkpoint, fall through to full recovery
        // within the same REPEATABLE READ snapshot.

        type CheckpointRow = (i64, JsonValue, i32, i32, Vec<u8>, Vec<u8>);
        let ckpt_row: Option<CheckpointRow> = sqlx::query_as(
            "SELECT position, version, validator_version, byte_length, sha256, data \
             FROM checkpoints \
             WHERE replica_id = $1",
        )
        .bind(meta.replica_id)
        .fetch_optional(&mut *tx)
        .await?;

        let checkpoint = match ckpt_row {
            Some((pos, ver_json, validator_version, byte_len, sha_bytes, data)) => {
                if pos > meta.head_position
                    || data.len() != usize::try_from(byte_len).unwrap_or(usize::MAX)
                    || parse_hash_bytes(&sha_bytes)? != AssetHash::digest(&data)
                {
                    return Ok(ReplicaReadOutcome::Corrupt {
                        replica_id: meta.replica_id,
                    });
                }
                Some(StoredCheckpoint {
                    position: pos,
                    version: parse_wire_version(ver_json)?,
                    validator_version,
                    data,
                })
            }
            None => None,
        };

        let start_after = checkpoint.as_ref().map_or(0, |c| c.position);
        let Some(tail_res) =
            try_read_contiguous_updates(&mut tx, meta.replica_id, start_after, meta.head_position)
                .await?
        else {
            return Ok(ReplicaReadOutcome::Corrupt {
                replica_id: meta.replica_id,
            });
        };

        match tail_res {
            Ok(updates) => Ok(ReplicaReadOutcome::FullRecovery {
                meta,
                checkpoint,
                updates,
            }),
            Err(()) => Ok(ReplicaReadOutcome::Corrupt {
                replica_id: meta.replica_id,
            }),
        }
    }

    pub async fn pause_corrupt_replica(&self, user_id: Uuid, replica_id: Uuid) -> ApiResult<()> {
        sqlx::query("UPDATE replicas SET paused = TRUE WHERE id = $1 AND user_id = $2")
            .bind(replica_id)
            .bind(user_id)
            .execute(&self.pool)
            .await?;
        Ok(())
    }

    pub async fn commit_replica_push(
        &self,
        params: CommitPushParams<'_>,
    ) -> ApiResult<PushCommitOutcome> {
        let mut tx = self.pool.begin().await?;
        lock_user_shared(&mut tx, params.user_id).await?;

        let row: Option<(bool, i64, JsonValue, Option<DateTime<Utc>>)> = sqlx::query_as(
            "SELECT paused, head_position, version, purged_at \
             FROM replicas \
             WHERE id = $1 AND user_id = $2 \
             FOR UPDATE",
        )
        .bind(params.replica_id)
        .bind(params.user_id)
        .fetch_optional(&mut *tx)
        .await?;

        let Some((paused, current_pos, ver_json, purged_at)) = row else {
            return Err(ApiError::NotFound);
        };
        if purged_at.is_some() {
            return Err(ApiError::DocPurged {
                final_version: parse_wire_version(ver_json)?,
            });
        }
        if paused {
            return Err(ApiError::ReplicaPaused);
        }
        if current_pos != params.expected_head_position {
            return Ok(PushCommitOutcome::StaleHead);
        }

        let new_position = current_pos + 1;
        let new_ver_json = serde_json::to_value(params.new_version)
            .map_err(|e| ApiError::Internal(e.to_string()))?;
        let byte_len = i32::try_from(params.update_bytes.len())
            .map_err(|_| ApiError::InvalidData("replica update exceeds integer bound".into()))?;
        let sha = AssetHash::digest(params.update_bytes);

        sqlx::query(
            "UPDATE replicas \
             SET initialized = TRUE, head_position = $2, version = $3 \
             WHERE id = $1",
        )
        .bind(params.replica_id)
        .bind(new_position)
        .bind(&new_ver_json)
        .execute(&mut *tx)
        .await?;

        sqlx::query(
            "INSERT INTO updates (replica_id, position, byte_length, sha256, data, created_at) \
             VALUES ($1, $2, $3, $4, $5, $6)",
        )
        .bind(params.replica_id)
        .bind(new_position)
        .bind(byte_len)
        .bind(sha.as_bytes().as_slice())
        .bind(params.update_bytes)
        .bind(params.now)
        .execute(&mut *tx)
        .await?;

        if let Some(note_ids) = params.discovered_workspace_notes
            && !note_ids.is_empty()
        {
            let row_ids: Vec<Uuid> = note_ids.iter().map(|_| Uuid::now_v7()).collect();
            sqlx::query(
                "INSERT INTO replicas \
                 (id, user_id, kind, doc_id, initialized, paused, head_position, version, created_at) \
                 SELECT t.id, $1, 'note', t.doc_id, FALSE, FALSE, 0, '{}'::jsonb, $4 \
                 FROM UNNEST($2::uuid[], $3::uuid[]) AS t(id, doc_id) \
                 ON CONFLICT (user_id, doc_id) DO NOTHING",
            )
            .bind(params.user_id)
            .bind(&row_ids)
            .bind(note_ids)
            .bind(params.now)
            .execute(&mut *tx)
            .await?;
        }

        if let Some(note_assets) = params.note_assets {
            let old_hashes: Vec<(Vec<u8>,)> =
                sqlx::query_as("SELECT hash FROM asset_refs WHERE replica_id = $1")
                    .bind(params.replica_id)
                    .fetch_all(&mut *tx)
                    .await?;
            let previous_vec: Vec<Vec<u8>> = old_hashes.into_iter().map(|(h,)| h).collect();

            sqlx::query("DELETE FROM asset_refs WHERE replica_id = $1")
                .bind(params.replica_id)
                .execute(&mut *tx)
                .await?;

            for (hash, usage) in note_assets {
                let hidden_json = serde_json::to_value(&usage.hidden_refs)
                    .map_err(|e| ApiError::Internal(e.to_string()))?;
                sqlx::query(
                    "INSERT INTO asset_refs (replica_id, hash, required, hidden_refs) \
                     VALUES ($1, $2, $3, $4)",
                )
                .bind(params.replica_id)
                .bind(hash.as_bytes().as_slice())
                .bind(usage.required)
                .bind(&hidden_json)
                .execute(&mut *tx)
                .await?;
            }

            extend_protection_for_newly_unreferenced_tx(
                &mut tx,
                params.user_id,
                &previous_vec,
                params.protection_until,
            )
            .await?;
        }

        tx.commit().await?;
        Ok(PushCommitOutcome::Committed { new_position })
    }

    pub async fn save_checkpoint(
        &self,
        replica_id: Uuid,
        position: i64,
        version: &WireVersion,
        validator_version: i32,
        snapshot_bytes: &[u8],
    ) -> ApiResult<bool> {
        let mut tx = self.pool.begin().await?;

        let row: Option<(bool, i64, Option<DateTime<Utc>>)> = sqlx::query_as(
            "SELECT paused, head_position, purged_at \
             FROM replicas \
             WHERE id = $1 \
             FOR UPDATE",
        )
        .bind(replica_id)
        .fetch_optional(&mut *tx)
        .await?;

        let Some((paused, head_pos, purged_at)) = row else {
            return Ok(false);
        };
        if paused || purged_at.is_some() || position <= 0 || position > head_pos {
            return Ok(false);
        }

        let existing_pos: Option<(i64,)> =
            sqlx::query_as("SELECT position FROM checkpoints WHERE replica_id = $1 FOR UPDATE")
                .bind(replica_id)
                .fetch_optional(&mut *tx)
                .await?;
        if let Some((cur_ckpt_pos,)) = existing_pos
            && cur_ckpt_pos >= position
        {
            return Ok(false);
        }

        let ver_json =
            serde_json::to_value(version).map_err(|e| ApiError::Internal(e.to_string()))?;
        let byte_len = i32::try_from(snapshot_bytes.len())
            .map_err(|_| ApiError::Internal("checkpoint snapshot exceeds i32 bound".into()))?;
        let sha = AssetHash::digest(snapshot_bytes);

        sqlx::query(
            "INSERT INTO checkpoints \
             (replica_id, position, version, validator_version, byte_length, sha256, data, updated_at) \
             VALUES ($1, $2, $3, $4, $5, $6, $7, now()) \
             ON CONFLICT (replica_id) DO UPDATE SET \
                 position = EXCLUDED.position, \
                 version = EXCLUDED.version, \
                 validator_version = EXCLUDED.validator_version, \
                 byte_length = EXCLUDED.byte_length, \
                 sha256 = EXCLUDED.sha256, \
                 data = EXCLUDED.data, \
                 updated_at = now()",
        )
        .bind(replica_id)
        .bind(position)
        .bind(&ver_json)
        .bind(validator_version)
        .bind(byte_len)
        .bind(sha.as_bytes().as_slice())
        .bind(snapshot_bytes)
        .execute(&mut *tx)
        .await?;

        sqlx::query("DELETE FROM updates WHERE replica_id = $1 AND position <= $2")
            .bind(replica_id)
            .bind(position)
            .execute(&mut *tx)
            .await?;

        tx.commit().await?;
        Ok(true)
    }

    pub async fn commit_workspace_purge(
        &self,
        params: PurgeWorkspaceParams<'_>,
    ) -> ApiResult<IdempotentCommit<PurgeCommitOutcome>> {
        let mut tx = self.pool.begin().await?;

        // Lock 1: Account exclusive lock serializes all concurrent `requestId` attempts per user!
        lock_user_exclusive(&mut tx, params.user_id).await?;

        if let Some((status_code, body)) = lookup_idempotency_tx(
            &mut tx,
            params.user_id,
            params.request_id,
            "workspace_purge",
            params.request_hash,
            params.now,
        )
        .await?
        {
            return Ok(IdempotentCommit::Replay { status_code, body });
        }

        // Lock 2a: Workspace replica
        let ws_row: Option<(bool, i64)> = sqlx::query_as(
            "SELECT paused, head_position FROM replicas WHERE id = $1 AND user_id = $2 FOR UPDATE",
        )
        .bind(params.workspace_replica_id)
        .bind(params.user_id)
        .fetch_optional(&mut *tx)
        .await?;

        let Some((ws_paused, ws_head_pos)) = ws_row else {
            return Err(ApiError::NotFound);
        };
        if ws_paused {
            return Err(ApiError::ReplicaPaused);
        }
        if ws_head_pos != params.expected_workspace_position {
            return Ok(IdempotentCommit::Executed(
                PurgeCommitOutcome::StaleWorkspace,
            ));
        }

        // Lock 2b: Target note replicas in ascending `doc_id` (`BTreeMap` order).
        let mut target_note_replica_ids = Vec::with_capacity(params.expected_note_versions.len());
        for (&doc_id, expected_ver) in params.expected_note_versions {
            let note_row: Option<(Uuid, bool, JsonValue, Option<DateTime<Utc>>)> = sqlx::query_as(
                "SELECT id, paused, version, purged_at \
                 FROM replicas \
                 WHERE user_id = $1 AND kind = 'note' AND doc_id = $2 \
                 FOR UPDATE",
            )
            .bind(params.user_id)
            .bind(doc_id)
            .fetch_optional(&mut *tx)
            .await?;

            match note_row {
                Some((rep_id, paused, ver_json, purged_at)) => {
                    if paused {
                        return Err(ApiError::ReplicaPaused);
                    }
                    if purged_at.is_some() {
                        return Err(ApiError::VersionChanged);
                    }
                    let actual_ver = parse_wire_version(ver_json)?;
                    if &actual_ver != expected_ver {
                        return Err(ApiError::VersionChanged);
                    }
                    target_note_replica_ids.push(rep_id);
                }
                None => {
                    if !expected_ver.is_empty() {
                        return Err(ApiError::VersionChanged);
                    }
                    let new_rep_id = Uuid::now_v7();
                    sqlx::query(
                        "INSERT INTO replicas \
                         (id, user_id, kind, doc_id, initialized, paused, head_position, version, created_at) \
                         VALUES ($1, $2, 'note', $3, FALSE, FALSE, 0, '{}'::jsonb, $4)",
                    )
                    .bind(new_rep_id)
                    .bind(params.user_id)
                    .bind(doc_id)
                    .bind(params.now)
                    .execute(&mut *tx)
                    .await?;
                    target_note_replica_ids.push(new_rep_id);
                }
            }
        }

        // Write permanent workspace purge update.
        let new_ws_pos = ws_head_pos + 1;
        let ws_ver_json = serde_json::to_value(params.new_workspace_version)
            .map_err(|e| ApiError::Internal(e.to_string()))?;
        let byte_len = i32::try_from(params.workspace_update.len())
            .map_err(|_| ApiError::InvalidData("workspace purge update too large".into()))?;
        let sha = AssetHash::digest(params.workspace_update);

        sqlx::query("UPDATE replicas SET head_position = $2, version = $3 WHERE id = $1")
            .bind(params.workspace_replica_id)
            .bind(new_ws_pos)
            .bind(&ws_ver_json)
            .execute(&mut *tx)
            .await?;

        sqlx::query(
            "INSERT INTO updates (replica_id, position, byte_length, sha256, data, created_at) \
             VALUES ($1, $2, $3, $4, $5, $6)",
        )
        .bind(params.workspace_replica_id)
        .bind(new_ws_pos)
        .bind(byte_len)
        .bind(sha.as_bytes().as_slice())
        .bind(params.workspace_update)
        .bind(params.now)
        .execute(&mut *tx)
        .await?;

        // Seal purged note replicas, collect their former asset references, and drop payloads.
        let mut former_hashes: Vec<Vec<u8>> = Vec::new();
        if !target_note_replica_ids.is_empty() {
            super::exports::cancel_purged_exports_tx(
                &mut tx,
                params.user_id,
                &params
                    .expected_note_versions
                    .keys()
                    .copied()
                    .collect::<Vec<_>>(),
                params.recheck_window_secs,
            )
            .await?;

            let ref_rows: Vec<(Vec<u8>,)> =
                sqlx::query_as("SELECT DISTINCT hash FROM asset_refs WHERE replica_id = ANY($1)")
                    .bind(&target_note_replica_ids)
                    .fetch_all(&mut *tx)
                    .await?;
            former_hashes = ref_rows.into_iter().map(|(h,)| h).collect();

            sqlx::query("UPDATE replicas SET purged_at = $2 WHERE id = ANY($1)")
                .bind(&target_note_replica_ids)
                .bind(params.now)
                .execute(&mut *tx)
                .await?;

            sqlx::query("DELETE FROM checkpoints WHERE replica_id = ANY($1)")
                .bind(&target_note_replica_ids)
                .execute(&mut *tx)
                .await?;

            sqlx::query("DELETE FROM updates WHERE replica_id = ANY($1)")
                .bind(&target_note_replica_ids)
                .execute(&mut *tx)
                .await?;

            sqlx::query("DELETE FROM asset_refs WHERE replica_id = ANY($1)")
                .bind(&target_note_replica_ids)
                .execute(&mut *tx)
                .await?;
        }

        extend_protection_for_newly_unreferenced_tx(
            &mut tx,
            params.user_id,
            &former_hashes,
            params.protection_until,
        )
        .await?;

        save_idempotency_tx(
            &mut tx,
            params.user_id,
            params.request_id,
            "workspace_purge",
            params.request_hash,
            200,
            params.response_body,
            params.idempotency_expires_at,
        )
        .await?;

        tx.commit().await?;
        Ok(IdempotentCommit::Executed(PurgeCommitOutcome::Committed))
    }
}

fn decode_replica_meta(row: ReplicaRow) -> ApiResult<ReplicaMeta> {
    let (replica_id, initialized, paused, head_position, ver_json, purged_at) = row;
    Ok(ReplicaMeta {
        replica_id,
        initialized,
        paused,
        head_position,
        version: parse_wire_version(ver_json)?,
        purged_at,
    })
}

/// Returns:
/// - `Ok(None)` if some positions in `(after_pos, head_pos]` were already compacted away
/// - `Ok(Some(Err(())))` if a stored row failed `byte_length` or `sha256` integrity check
/// - `Ok(Some(Ok(updates)))` if all positions `(after_pos, head_pos]` are contiguous and valid
async fn try_read_contiguous_updates(
    tx: &mut Transaction<'_, Postgres>,
    replica_id: Uuid,
    after_pos: i64,
    head_pos: i64,
) -> ApiResult<Option<Result<Vec<StoredUpdate>, ()>>> {
    if after_pos == head_pos {
        return Ok(Some(Ok(Vec::new())));
    }
    let rows: Vec<(i64, i32, Vec<u8>, Vec<u8>)> = sqlx::query_as(
        "SELECT position, byte_length, sha256, data \
         FROM updates \
         WHERE replica_id = $1 AND position > $2 AND position <= $3 \
         ORDER BY position ASC",
    )
    .bind(replica_id)
    .bind(after_pos)
    .bind(head_pos)
    .fetch_all(&mut **tx)
    .await?;

    let expected_count = usize::try_from(head_pos - after_pos).unwrap_or(usize::MAX);
    if rows.len() != expected_count {
        return Ok(None);
    }

    let mut out = Vec::with_capacity(rows.len());
    for (expected_pos, (pos, byte_len, sha_bytes, data)) in (after_pos + 1..).zip(rows) {
        if pos != expected_pos {
            return Ok(None);
        }
        if data.len() != usize::try_from(byte_len).unwrap_or(usize::MAX)
            || parse_hash_bytes(&sha_bytes)? != AssetHash::digest(&data)
        {
            return Ok(Some(Err(())));
        }
        out.push(StoredUpdate {
            position: pos,
            data,
        });
    }
    Ok(Some(Ok(out)))
}
