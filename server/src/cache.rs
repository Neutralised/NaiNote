//! Bounded-byte LRU cache of logically immutable `Arc<WorkspaceReplica>` and
//! `Arc<NoteReplica>` instances.
//!
//! Readers share the `Arc` directly (`O(1)` atomic refcount under the cache mutex,
//! zero `LoroDoc::fork()` calls), while writers construct a single merged fork outside
//! the lock. Enforces monotonic writeback (`new_position > existing.position`) and
//! maintains the strict invariant `used_bytes <= max_bytes` across weight updates.

use std::collections::{HashMap, VecDeque};
use std::sync::{Arc, Mutex};

use shared_core::{NoteReplica, Uuid, WireVersion, WorkspaceReplica};

#[derive(Clone)]
pub enum CachedReplicaKind {
    Workspace(Arc<WorkspaceReplica>),
    Note(Arc<NoteReplica>),
}

#[derive(Clone)]
pub struct CachedReplica {
    pub position: i64,
    pub version: WireVersion,
    pub replica: CachedReplicaKind,
    pub approx_bytes: usize,
}

struct Inner {
    max_bytes: usize,
    used_bytes: usize,
    entries: HashMap<(Uuid, Uuid), CachedReplica>,
    lru: VecDeque<(Uuid, Uuid)>,
}

pub struct ReplicaCache {
    inner: Mutex<Inner>,
}

impl ReplicaCache {
    pub fn new(max_bytes: usize) -> Self {
        Self {
            inner: Mutex::new(Inner {
                max_bytes: max_bytes.max(64 * 1024),
                used_bytes: 0,
                entries: HashMap::new(),
                lru: VecDeque::new(),
            }),
        }
    }

    /// Estimate in-memory cache weight from durable serialized snapshot + tail update bytes.
    pub fn weight_for_serialized_bytes(serialized_bytes: usize) -> usize {
        serialized_bytes.saturating_mul(2).max(2048)
    }

    /// Add incremental tail update weight onto an existing cached replica's weight.
    pub fn weight_after_delta(previous_weight: usize, delta_bytes: usize) -> usize {
        previous_weight
            .max(2048)
            .saturating_add(delta_bytes.saturating_mul(2))
    }

    pub fn used_bytes(&self) -> usize {
        self.inner.lock().unwrap().used_bytes
    }

    pub fn max_bytes(&self) -> usize {
        self.inner.lock().unwrap().max_bytes
    }

    pub fn get(&self, user_id: Uuid, replica_id: Uuid) -> Option<CachedReplica> {
        let mut guard = self.inner.lock().unwrap();
        let key = (user_id, replica_id);
        // Clones only `Arc` pointers and small metadata (`O(1)`), never `LoroDoc::fork()`.
        let found = guard.entries.get(&key)?.clone();
        touch_lru(&mut guard.lru, key);
        Some(found)
    }

    pub fn put_if_newer(&self, user_id: Uuid, replica_id: Uuid, entry: CachedReplica) {
        let mut guard = self.inner.lock().unwrap();
        if entry.approx_bytes > guard.max_bytes {
            return;
        }
        let key = (user_id, replica_id);
        if let Some(existing) = guard.entries.get(&key)
            && existing.position >= entry.position
        {
            return;
        }
        if let Some(old) = guard.entries.remove(&key) {
            guard.used_bytes = guard.used_bytes.saturating_sub(old.approx_bytes);
            guard.lru.retain(|&k| k != key);
        }
        evict_until_fits(&mut guard, entry.approx_bytes);
        guard.used_bytes += entry.approx_bytes;
        guard.entries.insert(key, entry);
        guard.lru.push_back(key);
        debug_assert!(guard.used_bytes <= guard.max_bytes);
    }

    /// Rebase a cached entry's byte weight once a fresh compacted snapshot has been exported
    /// at `checkpoint_position`, strictly preserving `used_bytes <= max_bytes`.
    pub fn refresh_weight_at_position(
        &self,
        user_id: Uuid,
        replica_id: Uuid,
        checkpoint_position: i64,
        snapshot_bytes_len: usize,
    ) {
        let mut guard = self.inner.lock().unwrap();
        let key = (user_id, replica_id);
        let new_weight = Self::weight_for_serialized_bytes(snapshot_bytes_len);
        let Some((existing_pos, old_weight)) = guard
            .entries
            .get(&key)
            .map(|e| (e.position, e.approx_bytes))
        else {
            return;
        };
        if existing_pos != checkpoint_position {
            return;
        }

        if new_weight > guard.max_bytes {
            if let Some(removed) = guard.entries.remove(&key) {
                guard.used_bytes = guard.used_bytes.saturating_sub(removed.approx_bytes);
                guard.lru.retain(|&k| k != key);
            }
            return;
        }

        let max_other_bytes = guard.max_bytes - new_weight;
        let mut other_bytes = guard.used_bytes.saturating_sub(old_weight);

        while other_bytes > max_other_bytes {
            let Some(other_pos) = guard.lru.iter().position(|&k| k != key) else {
                break;
            };
            let victim_key = guard.lru.remove(other_pos).unwrap();
            if let Some(removed) = guard.entries.remove(&victim_key) {
                other_bytes = other_bytes.saturating_sub(removed.approx_bytes);
            }
        }

        if let Some(entry) = guard.entries.get_mut(&key) {
            entry.approx_bytes = new_weight;
            guard.used_bytes = other_bytes + new_weight;
        }
        debug_assert!(guard.used_bytes <= guard.max_bytes);
    }

    pub fn remove(&self, user_id: Uuid, replica_id: Uuid) {
        let mut guard = self.inner.lock().unwrap();
        let key = (user_id, replica_id);
        if let Some(removed) = guard.entries.remove(&key) {
            guard.used_bytes = guard.used_bytes.saturating_sub(removed.approx_bytes);
            guard.lru.retain(|&k| k != key);
        }
    }
}

fn evict_until_fits(guard: &mut Inner, needed_bytes: usize) {
    while guard.used_bytes + needed_bytes > guard.max_bytes {
        let Some(oldest) = guard.lru.pop_front() else {
            break;
        };
        if let Some(removed) = guard.entries.remove(&oldest) {
            guard.used_bytes = guard.used_bytes.saturating_sub(removed.approx_bytes);
        }
    }
}

fn touch_lru(lru: &mut VecDeque<(Uuid, Uuid)>, key: (Uuid, Uuid)) {
    if lru.back() == Some(&key) {
        return;
    }
    lru.retain(|&k| k != key);
    lru.push_back(key);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn refresh_weight_evicts_siblings_even_when_target_is_oldest_in_lru() {
        let cache = ReplicaCache::new(65_536);
        let user = Uuid::now_v7();
        let rep_a = Uuid::now_v7();
        let rep_b = Uuid::now_v7();
        let ws = Arc::new(WorkspaceReplica::new_cloud().unwrap());

        // Insert A (4,000 bytes, oldest in LRU), then B (60,000 bytes) -> total 64,000 <= 65,536.
        cache.put_if_newer(
            user,
            rep_a,
            CachedReplica {
                position: 4,
                version: WireVersion::default(),
                replica: CachedReplicaKind::Workspace(Arc::clone(&ws)),
                approx_bytes: 4_000,
            },
        );
        cache.put_if_newer(
            user,
            rep_b,
            CachedReplica {
                position: 2,
                version: WireVersion::default(),
                replica: CachedReplicaKind::Workspace(Arc::clone(&ws)),
                approx_bytes: 60_000,
            },
        );
        assert_eq!(cache.used_bytes(), 64_000);

        // Increase A's weight to 32,000 bytes (`snapshot_bytes_len = 16,000 -> weight = 32,000`):
        // previously broke early at `oldest == rep_a` and recorded 92,000 > 65,536!
        cache.refresh_weight_at_position(user, rep_a, 4, 16_000);
        assert!(cache.used_bytes() <= cache.max_bytes());
        assert_eq!(cache.used_bytes(), 32_000);
        assert!(cache.get(user, rep_a).is_some());
        assert!(cache.get(user, rep_b).is_none());
    }
}
