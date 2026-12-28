//! `WorkspaceReplica`: directory tree, recycle bin projection, client write guards,
//! and server-side purge verification/execution using fresh unused `PeerID`s.

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};

use loro::{ExportMode, LoroDoc, LoroMap, LoroValue, TreeID, TreeParentId};
use serde::{Deserialize, Serialize};
use sha2::{Digest as _, Sha256};

use crate::protocol::WireVersion;
use crate::replica::{VALIDATOR_VERSION, import_complete};
use crate::{Error, Result, Uuid, VersionVector, history, schema};

const FOLDER_FIELDS: &[&str] = &["kind", "folderId", "name", "trashed"];
const FOLDER_PURGED_FIELDS: &[&str] = &["kind", "folderId", "name", "trashed", "purged"];
const NOTE_FIELDS: &[&str] = &["kind", "docId", "name", "trashed"];
const NOTE_PURGED_FIELDS: &[&str] = &["kind", "docId", "name", "trashed", "purged"];

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum WorkspaceEntryKind {
    Folder,
    Note,
}

pub(crate) fn parse_entry_name(value: &str) -> Result<&str> {
    let name = value.trim();
    if name.is_empty() {
        return Err(Error::Invalid("empty workspace name"));
    }
    if name.chars().nth(255).is_some()
        || value
            .chars()
            .any(|c| c.is_control() || matches!(c, '\u{2028}' | '\u{2029}'))
    {
        return Err(Error::Invalid("workspace entry name"));
    }
    Ok(name)
}

/// Projected live entry (skipping `purged = true` nodes and promoting live children
/// whose direct parent was purged to the root directory).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WorkspaceEntry {
    pub id: Uuid,
    pub kind: WorkspaceEntryKind,
    pub parent_id: Option<Uuid>,
    pub name: String,
    pub trashed: bool,
    /// True if this entry or any live ancestor in the projected tree has `trashed = true`.
    pub in_trash: bool,
}

/// One member confirmed by the user for `POST /workspace/purge`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PurgeMember {
    pub id: Uuid,
    pub kind: WorkspaceEntryKind,
    pub parent_id: Option<Uuid>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub version: Option<WireVersion>,
}

/// Prepared server-side purge update ready to commit under account and replica locks.
pub struct PurgePlan {
    pub workspace_update: Vec<u8>,
    pub updated_workspace: WorkspaceReplica,
    pub note_versions: BTreeMap<Uuid, VersionVector>,
}

/// Local writer state for a client-editable `WorkspaceReplica`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct WorkspaceWriter {
    peer_id: u64,
    next_counter: i32,
}

impl WorkspaceWriter {
    pub fn new(peer_id: u64, next_counter: i32) -> Result<Self> {
        if peer_id == u64::MAX || next_counter < 0 {
            return Err(Error::Invalid("workspace writer state"));
        }
        Ok(Self {
            peer_id,
            next_counter,
        })
    }

    pub const fn peer_id(self) -> u64 {
        self.peer_id
    }

    pub const fn next_counter(self) -> i32 {
        self.next_counter
    }
}

#[derive(Clone, Debug)]
struct RawEntry {
    tree_id: TreeID,
    id: Uuid,
    kind: WorkspaceEntryKind,
    raw_parent: Option<TreeID>,
    name: String,
    trashed: bool,
    purged: bool,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct WorkspaceView {
    pub entries: Vec<WorkspaceEntry>,
}

impl WorkspaceView {
    pub fn get(&self, id: Uuid) -> Option<&WorkspaceEntry> {
        self.entries.iter().find(|e| e.id == id)
    }

    pub fn note_title(&self, doc_id: Uuid) -> Option<&str> {
        self.entries
            .iter()
            .find(|e| e.kind == WorkspaceEntryKind::Note && e.id == doc_id)
            .map(|e| e.name.as_str())
    }

    pub fn live_note_ids(&self) -> BTreeSet<Uuid> {
        self.entries
            .iter()
            .filter(|e| e.kind == WorkspaceEntryKind::Note)
            .map(|e| e.id)
            .collect()
    }

    /// Collect a trashed target and its live projected descendants in pre-order.
    pub fn trashed_subtree(&self, target_id: Uuid) -> Result<Vec<&WorkspaceEntry>> {
        let target = self.get(target_id).ok_or(Error::VersionChanged)?;
        if !target.in_trash {
            return Err(Error::VersionChanged);
        }
        let mut children_map: HashMap<Uuid, Vec<&WorkspaceEntry>> = HashMap::new();
        for entry in &self.entries {
            if let Some(pid) = entry.parent_id {
                children_map.entry(pid).or_default().push(entry);
            }
        }
        let mut out = Vec::new();
        let mut stack = vec![target];
        while let Some(node) = stack.pop() {
            out.push(node);
            if let Some(kids) = children_map.get(&node.id) {
                for kid in kids.iter().rev() {
                    stack.push(kid);
                }
            }
        }
        Ok(out)
    }
}

/// Generate a fresh random 64-bit `PeerID` not yet present in `vv`.
pub fn fresh_unused_peer_id(vv: &VersionVector) -> u64 {
    loop {
        let u1 = Uuid::now_v7();
        let u2 = Uuid::now_v7();
        let mut hasher = Sha256::new();
        hasher.update(u1.as_bytes());
        hasher.update(u2.as_bytes());
        let digest = hasher.finalize();
        let candidate = u64::from_le_bytes(digest[0..8].try_into().unwrap());
        if candidate != 0 && candidate != u64::MAX && !vv.contains_key(&candidate) {
            return candidate;
        }
    }
}

pub struct WorkspaceReplica {
    doc: LoroDoc,
    view: WorkspaceView,
}

impl Clone for WorkspaceReplica {
    fn clone(&self) -> Self {
        Self {
            doc: self.doc.fork(),
            view: self.view.clone(),
        }
    }
}

impl WorkspaceReplica {
    pub const VALIDATOR_VERSION: i32 = VALIDATOR_VERSION;

    /// Create an independent writable fork without mutating `self`.
    pub fn fork(&self) -> Self {
        self.clone()
    }

    /// Bootstrap a new workspace with a fresh writer for its initial history.
    pub fn new_cloud() -> Result<Self> {
        let doc = LoroDoc::new();
        let peer = fresh_unused_peer_id(&VersionVector::new());
        doc.set_peer_id(peer)?;
        let meta = doc.get_map("meta");
        meta.insert("schemaVersion", schema::SCHEMA_VERSION)?;
        let tree = doc.get_tree("entries");
        tree.enable_fractional_index(0);
        doc.commit();
        let view = project_workspace(&doc)?;
        Ok(Self { doc, view })
    }

    pub fn view(&self) -> &WorkspaceView {
        &self.view
    }

    pub fn version(&self) -> VersionVector {
        self.doc.oplog_vv()
    }

    pub fn writer_state(&self) -> WorkspaceWriter {
        let peer_id = self.doc.peer_id();
        let next_counter = self.version().get(&peer_id).copied().unwrap_or(0);
        WorkspaceWriter {
            peer_id,
            next_counter,
        }
    }

    pub fn snapshot(&self) -> Result<Vec<u8>> {
        Ok(self.doc.export(ExportMode::Snapshot)?)
    }

    pub fn updates_since(&self, version: &VersionVector) -> Result<Vec<u8>> {
        if version.values().any(|&c| c < 0) {
            return Err(Error::Invalid("version vector"));
        }
        Ok(self.doc.export(ExportMode::updates(version))?)
    }

    pub fn from_snapshot(snapshot: &[u8]) -> Result<Self> {
        Self::recover(Some(snapshot), [], None)
    }

    pub fn recover<'a>(
        snapshot: Option<&[u8]>,
        updates: impl IntoIterator<Item = &'a [u8]>,
        writer: Option<WorkspaceWriter>,
    ) -> Result<Self> {
        let doc = LoroDoc::new();
        doc.get_tree("entries").enable_fractional_index(0);
        if let Some(snapshot) = snapshot {
            import_complete(&doc, snapshot)?;
        }
        for update in updates {
            import_complete(&doc, update)?;
        }
        history::check_workspace(&doc, None, true)?;
        let view = project_workspace(&doc)?;
        apply_workspace_writer(&doc, writer)?;
        Ok(Self { doc, view })
    }

    /// Cold recovery from a server-generated checkpoint matching `VALIDATOR_VERSION`.
    pub fn recover_trusted<'a>(
        trusted_snapshot: &[u8],
        expected_snapshot_version: &VersionVector,
        updates: impl IntoIterator<Item = &'a [u8]>,
        writer: Option<WorkspaceWriter>,
    ) -> Result<Self> {
        let baseline = LoroDoc::new();
        baseline.get_tree("entries").enable_fractional_index(0);
        import_complete(&baseline, trusted_snapshot)?;
        if baseline.is_shallow() {
            return Err(Error::Invalid("incomplete workspace history"));
        }
        if !crate::protocol::version_eq(&baseline.oplog_vv(), expected_snapshot_version) {
            return Err(Error::Invalid("checkpoint version mismatch"));
        }
        let base_view = project_workspace(&baseline)?;

        let mut iter = updates.into_iter().peekable();
        if iter.peek().is_none() {
            apply_workspace_writer(&baseline, writer)?;
            return Ok(Self {
                doc: baseline,
                view: base_view,
            });
        }

        let doc = baseline.fork();
        doc.get_tree("entries").enable_fractional_index(0);
        for update in iter {
            import_complete(&doc, update)?;
        }
        history::check_workspace(&doc, Some(&baseline), true)?;
        let view = project_workspace(&doc)?;
        apply_workspace_writer(&doc, writer)?;
        Ok(Self { doc, view })
    }

    /// Server-side merge of an untrusted client update (`purged` edits are forbidden).
    pub fn merge_client(&mut self, bytes: &[u8]) -> Result<bool> {
        let mut changed = false;
        self.merge_inner(bytes, false, |_, _| {
            changed = true;
            Ok::<_, Error>(())
        })?;
        Ok(changed)
    }

    /// Server-side single-fork merge of an untrusted client update: forks `self` once
    /// and returns the merged workspace directly (`Ok(None)` if no new operations).
    pub fn merge_client_to_fork(&self, bytes: &[u8]) -> Result<Option<Self>> {
        let candidate = self.doc.fork();
        candidate.get_tree("entries").enable_fractional_index(0);
        import_complete(&candidate, bytes)?;
        if crate::protocol::version_eq(&candidate.oplog_vv(), &self.version()) {
            return Ok(None);
        }
        history::check_workspace(&candidate, Some(&self.doc), false)?;
        let view = project_workspace(&candidate)?;
        Ok(Some(Self {
            doc: candidate,
            view,
        }))
    }

    /// Single-fork batch catch-up over remote/server tail updates.
    pub fn merge_remote_updates_to_fork<'a>(
        &self,
        updates: impl IntoIterator<Item = &'a [u8]>,
    ) -> Result<Self> {
        let candidate = self.doc.fork();
        candidate.get_tree("entries").enable_fractional_index(0);
        for update in updates {
            import_complete(&candidate, update)?;
        }
        if crate::protocol::version_eq(&candidate.oplog_vv(), &self.version()) {
            return Ok(Self {
                doc: candidate,
                view: self.view.clone(),
            });
        }
        history::check_workspace(&candidate, Some(&self.doc), true)?;
        let view = project_workspace(&candidate)?;
        Ok(Self {
            doc: candidate,
            view,
        })
    }

    pub fn merge_client_with<E: From<Error>>(
        &mut self,
        bytes: &[u8],
        persist: impl FnOnce(&WorkspaceView, &VersionVector) -> std::result::Result<(), E>,
    ) -> std::result::Result<(), E> {
        self.merge_inner(bytes, false, persist)
    }

    /// Client-side merge of a remote/server update (which may carry server-authored `purged = true`).
    pub fn merge_remote(&mut self, bytes: &[u8]) -> Result<bool> {
        let mut changed = false;
        self.merge_inner(bytes, true, |_, _| {
            changed = true;
            Ok::<_, Error>(())
        })?;
        Ok(changed)
    }

    fn merge_inner<E: From<Error>>(
        &mut self,
        bytes: &[u8],
        allow_server_purge: bool,
        persist: impl FnOnce(&WorkspaceView, &VersionVector) -> std::result::Result<(), E>,
    ) -> std::result::Result<(), E> {
        let candidate = self.doc.fork();
        candidate.get_tree("entries").enable_fractional_index(0);
        import_complete(&candidate, bytes)?;
        let before = self.version();
        let version = candidate.oplog_vv();
        if crate::protocol::version_eq(&version, &before) {
            return Ok(());
        }
        history::check_workspace(&candidate, Some(&self.doc), allow_server_purge)?;
        let view = project_workspace(&candidate)?;
        persist(&view, &version)?;
        import_complete(&self.doc, bytes)?;
        self.doc.get_tree("entries").enable_fractional_index(0);
        self.view = view;
        Ok(())
    }

    // ---------------- Client Directory Editing Intentions ----------------

    pub fn create_folder(&mut self, parent_id: Option<Uuid>, name: &str) -> Result<Uuid> {
        let id = Uuid::now_v7();
        self.create_entry(parent_id, WorkspaceEntryKind::Folder, id, name)?;
        Ok(id)
    }

    pub fn create_note(&mut self, parent_id: Option<Uuid>, doc_id: Uuid, name: &str) -> Result<()> {
        schema::require_v7(doc_id)?;
        self.create_entry(parent_id, WorkspaceEntryKind::Note, doc_id, name)
    }

    fn create_entry(
        &mut self,
        parent: Option<Uuid>,
        kind: WorkspaceEntryKind,
        id: Uuid,
        name: &str,
    ) -> Result<()> {
        let name = parse_entry_name(name)?;
        let parent = self.resolve_live_folder_parent(parent)?;
        self.edit(|doc| {
            insert_entry(doc, parent, kind, id, name, false)?;
            Ok(())
        })
    }

    /// A pre-sync workspace has an unrelated schema root. Import its projected
    /// entries in tree order, retaining business IDs and direct trash flags.
    pub(crate) fn adopt_entries(&mut self, local: &WorkspaceView) -> Result<()> {
        if local.entries.is_empty() {
            return Ok(());
        }
        self.edit(|doc| {
            let mut nodes = HashMap::new();
            for entry in &local.entries {
                let parent = match entry.parent_id {
                    Some(id) => {
                        TreeParentId::Node(*nodes.get(&id).ok_or(Error::Invalid("missing folder"))?)
                    }
                    None => TreeParentId::Root,
                };
                let node = insert_entry(
                    doc,
                    parent,
                    entry.kind,
                    entry.id,
                    &entry.name,
                    entry.trashed,
                )?;
                nodes.insert(entry.id, node);
            }
            Ok(())
        })
    }

    pub fn rename(&mut self, entry_id: Uuid, name: &str) -> Result<()> {
        let target = self.live_entry(entry_id)?;
        let name = parse_entry_name(name)?;
        self.edit(|doc| {
            let meta = doc.get_tree("entries").get_meta(target.tree_id)?;
            meta.insert("name", name)?;
            Ok(())
        })
    }

    pub fn move_entry(
        &mut self,
        entry_id: Uuid,
        new_parent_id: Option<Uuid>,
        index: Option<usize>,
    ) -> Result<()> {
        let target = self.live_entry(entry_id)?.tree_id;
        if let Some(pid) = new_parent_id {
            if pid == entry_id {
                return Err(Error::Invalid("cannot move folder into itself"));
            }
            // Reject cycles in projected hierarchy.
            let mut cursor = Some(pid);
            while let Some(cur) = cursor {
                if cur == entry_id {
                    return Err(Error::Invalid("cannot move folder into descendant"));
                }
                cursor = self.view.get(cur).and_then(|e| e.parent_id);
            }
        }
        let parent_tree = self.resolve_live_folder_parent(new_parent_id)?;
        self.edit(|doc| {
            let tree = doc.get_tree("entries");
            tree.enable_fractional_index(0);
            match index {
                Some(i) => tree.mov_to(target, parent_tree, i)?,
                None => tree.mov(target, parent_tree)?,
            }
            Ok(())
        })
    }

    pub fn trash_entry(&mut self, entry_id: Uuid) -> Result<()> {
        let target = self.live_entry(entry_id)?.tree_id;
        self.edit(|doc| {
            doc.get_tree("entries")
                .get_meta(target)?
                .insert("trashed", true)?;
            Ok(())
        })
    }

    /// Restore an entry from the recycle bin. If its parent remains in the recycle bin,
    /// move the restored entry to the root directory per `docs/data_model.md`.
    pub fn restore_entry(&mut self, entry_id: Uuid) -> Result<()> {
        let entry = self
            .view
            .get(entry_id)
            .ok_or(Error::Invalid("workspace entry not found"))?;
        let parent_in_trash = entry
            .parent_id
            .and_then(|pid| self.view.get(pid))
            .is_some_and(|p| p.in_trash);
        let target = self.live_entry(entry_id)?.tree_id;
        self.edit(|doc| {
            let tree = doc.get_tree("entries");
            tree.enable_fractional_index(0);
            if parent_in_trash {
                tree.mov(target, TreeParentId::Root)?;
            }
            tree.get_meta(target)?.insert("trashed", false)?;
            Ok(())
        })
    }

    // ---------------- Server Purge Planning ----------------

    /// Verify that `target_id` is still in the recycle bin and its projected live
    /// subtree matches `confirmed_members`, then produce an isolated purge update
    /// authored by a fresh unused `PeerID`.
    pub fn plan_purge(
        &self,
        target_id: Uuid,
        confirmed_members: &[PurgeMember],
    ) -> Result<PurgePlan> {
        if confirmed_members.is_empty() {
            return Err(Error::Invalid("empty purge list"));
        }
        let mut seen = HashSet::new();
        let mut note_versions = BTreeMap::new();
        let mut confirmed_shape = BTreeMap::new();
        for member in confirmed_members {
            schema::require_v7(member.id)?;
            if !seen.insert(member.id) {
                return Err(Error::Invalid("duplicate purge member"));
            }
            match (member.kind, &member.version) {
                (WorkspaceEntryKind::Note, Some(v)) => {
                    note_versions.insert(member.id, v.to_vv());
                }
                (WorkspaceEntryKind::Folder, None) => {}
                _ => return Err(Error::Invalid("purge member version")),
            }
            confirmed_shape.insert(member.id, (member.kind, member.parent_id));
        }
        if !confirmed_shape.contains_key(&target_id) {
            return Err(Error::Invalid("purge target missing from member list"));
        }

        let actual_subtree = self.view.trashed_subtree(target_id)?;
        if actual_subtree.len() != confirmed_shape.len() {
            return Err(Error::VersionChanged);
        }
        for actual in &actual_subtree {
            let Some(&(kind, parent_id)) = confirmed_shape.get(&actual.id) else {
                return Err(Error::VersionChanged);
            };
            if kind != actual.kind || parent_id != actual.parent_id {
                return Err(Error::VersionChanged);
            }
        }

        let raw_entries = read_raw_entries(&self.doc)?;
        let candidate = self.doc.fork();
        let tree = candidate.get_tree("entries");
        tree.enable_fractional_index(0);
        let before = candidate.oplog_vv();
        let server_peer = fresh_unused_peer_id(&before);
        candidate.set_peer_id(server_peer)?;

        for member in confirmed_members {
            let raw = raw_entries.get(&member.id).ok_or(Error::VersionChanged)?;
            if raw.purged {
                return Err(Error::VersionChanged);
            }
            tree.get_meta(raw.tree_id)?.insert("purged", true)?;
        }
        candidate.commit();

        history::check_workspace(&candidate, Some(&self.doc), true)?;
        let updated_view = project_workspace(&candidate)?;
        let workspace_update = candidate.export(ExportMode::updates(&before))?;

        Ok(PurgePlan {
            workspace_update,
            updated_workspace: Self {
                doc: candidate,
                view: updated_view,
            },
            note_versions,
        })
    }

    fn resolve_live_folder_parent(&self, parent_id: Option<Uuid>) -> Result<TreeParentId> {
        let Some(pid) = parent_id else {
            return Ok(TreeParentId::Root);
        };
        let raw = self.live_entry(pid)?;
        if raw.kind != WorkspaceEntryKind::Folder {
            return Err(Error::Invalid("parent must be a live folder"));
        }
        Ok(TreeParentId::Node(raw.tree_id))
    }

    fn live_entry(&self, entry_id: Uuid) -> Result<RawEntry> {
        let raw = read_raw_entries(&self.doc)?
            .remove(&entry_id)
            .ok_or(Error::Invalid("workspace entry not found"))?;
        if raw.purged {
            return Err(Error::Invalid("workspace entry is purged"));
        }
        Ok(raw)
    }

    fn edit<T>(&mut self, action: impl FnOnce(&LoroDoc) -> Result<T>) -> Result<T> {
        let candidate = self.doc.fork();
        candidate.set_peer_id(self.doc.peer_id())?;
        let res = action(&candidate)?;
        candidate.commit();
        history::check_workspace(&candidate, Some(&self.doc), false)?;
        let view = project_workspace(&candidate)?;
        self.doc = candidate;
        self.view = view;
        Ok(res)
    }
}

fn insert_entry(
    doc: &LoroDoc,
    parent: TreeParentId,
    kind: WorkspaceEntryKind,
    id: Uuid,
    name: &str,
    trashed: bool,
) -> Result<TreeID> {
    let tree = doc.get_tree("entries");
    tree.enable_fractional_index(0);
    let node = tree.create(parent)?;
    let meta = tree.get_meta(node)?;
    let (label, key) = match kind {
        WorkspaceEntryKind::Folder => ("folder", "folderId"),
        WorkspaceEntryKind::Note => ("note", "docId"),
    };
    meta.insert("kind", label)?;
    meta.insert(key, id.to_string())?;
    meta.insert("name", name)?;
    meta.insert("trashed", trashed)?;
    Ok(node)
}

fn apply_workspace_writer(doc: &LoroDoc, writer: Option<WorkspaceWriter>) -> Result<()> {
    if let Some(writer) = writer
        && doc.oplog_vv().get(&writer.peer_id).copied().unwrap_or(0) == writer.next_counter
    {
        doc.set_peer_id(writer.peer_id)?;
    }
    Ok(())
}

fn parse_entry_meta(
    tree_id: TreeID,
    raw_parent: Option<TreeID>,
    meta: &LoroMap,
) -> Result<RawEntry> {
    let fields = meta.get_value();
    let map = fields.as_map().ok_or(Error::Invalid("workspace entry"))?;
    let has_purged = map.contains_key("purged");
    let purged = if has_purged {
        if map.get("purged") != Some(&LoroValue::Bool(true)) {
            return Err(Error::Invalid("workspace purged flag"));
        }
        true
    } else {
        false
    };
    let kind_str = schema::string(map.get("kind").ok_or(Error::Invalid("workspace kind"))?)?;
    let (kind, id) = match kind_str {
        "folder" => {
            let expected = if has_purged {
                FOLDER_PURGED_FIELDS
            } else {
                FOLDER_FIELDS
            };
            schema::exact_fields(&fields, expected, "workspace folder fields")?;
            (
                WorkspaceEntryKind::Folder,
                schema::parse_id(schema::string(&fields["folderId"])?)?,
            )
        }
        "note" => {
            let expected = if has_purged {
                NOTE_PURGED_FIELDS
            } else {
                NOTE_FIELDS
            };
            schema::exact_fields(&fields, expected, "workspace note fields")?;
            (
                WorkspaceEntryKind::Note,
                schema::parse_id(schema::string(&fields["docId"])?)?,
            )
        }
        _ => return Err(Error::Invalid("workspace entry kind")),
    };
    let name = parse_entry_name(schema::string(&fields["name"])?)?.to_owned();
    let LoroValue::Bool(trashed) = fields["trashed"] else {
        return Err(Error::Invalid("workspace trashed flag"));
    };
    Ok(RawEntry {
        tree_id,
        id,
        kind,
        raw_parent,
        name,
        trashed,
        purged,
    })
}

fn read_raw_entries(doc: &LoroDoc) -> Result<HashMap<Uuid, RawEntry>> {
    let meta_fields = doc.get_map("meta").get_value();
    schema::exact_fields(&meta_fields, &["schemaVersion"], "workspace meta")?;
    let version = schema::integer(&meta_fields["schemaVersion"])?;
    if version != schema::SCHEMA_VERSION {
        return Err(Error::UnsupportedSchema(version));
    }

    let tree = doc.get_tree("entries");
    let nodes = tree.get_nodes(true);
    let mut by_tree = HashMap::with_capacity(nodes.len());
    let mut by_uuid = HashMap::with_capacity(nodes.len());

    for node in nodes {
        let raw_parent = match node.parent {
            TreeParentId::Root => None,
            TreeParentId::Node(pid) => Some(pid),
            TreeParentId::Deleted | TreeParentId::Unexist => {
                return Err(Error::Invalid("deleted workspace tree node"));
            }
        };
        let meta = tree.get_meta(node.id)?;
        let parsed = parse_entry_meta(node.id, raw_parent, &meta)?;
        if by_uuid.contains_key(&parsed.id) {
            return Err(Error::Invalid("duplicate workspace entry ID"));
        }
        by_tree.insert(node.id, parsed.clone());
        by_uuid.insert(parsed.id, parsed);
    }

    // Enforce invariant: only folders may ever be parent nodes.
    for entry in by_tree.values() {
        if let Some(parent_tid) = entry.raw_parent {
            let parent = by_tree
                .get(&parent_tid)
                .ok_or(Error::Invalid("missing workspace parent"))?;
            if parent.kind != WorkspaceEntryKind::Folder {
                return Err(Error::Invalid("note cannot have child entries"));
            }
        }
    }

    Ok(by_uuid)
}

fn project_workspace(doc: &LoroDoc) -> Result<WorkspaceView> {
    let by_uuid = read_raw_entries(doc)?;
    let mut by_tree: HashMap<TreeID, &RawEntry> = HashMap::with_capacity(by_uuid.len());
    for entry in by_uuid.values() {
        by_tree.insert(entry.tree_id, entry);
    }

    let tree = doc.get_tree("entries");
    let mut projected = Vec::new();

    // Traverse LoroTree in sibling fractional-index order.
    // Whenever a node has `purged = true`, it is omitted and any live direct children
    // are promoted to Root (`parent_id = None`, `parent_in_trash = false`) per data_model.md.
    fn walk(
        tree: &loro::LoroTree,
        by_tree: &HashMap<TreeID, &RawEntry>,
        nodes: &[TreeID],
        projected_parent: Option<Uuid>,
        parent_in_trash: bool,
        out: &mut Vec<WorkspaceEntry>,
    ) {
        for &tid in nodes {
            let Some(&raw) = by_tree.get(&tid) else {
                continue;
            };
            let kids = tree.children(tid).unwrap_or_default();
            if raw.purged {
                walk(tree, by_tree, &kids, None, false, out);
            } else {
                let in_trash = parent_in_trash || raw.trashed;
                out.push(WorkspaceEntry {
                    id: raw.id,
                    kind: raw.kind,
                    parent_id: projected_parent,
                    name: raw.name.clone(),
                    trashed: raw.trashed,
                    in_trash,
                });
                walk(tree, by_tree, &kids, Some(raw.id), in_trash, out);
            }
        }
    }

    let roots = tree.roots();
    walk(&tree, &by_tree, &roots, None, false, &mut projected);
    Ok(WorkspaceView { entries: projected })
}
