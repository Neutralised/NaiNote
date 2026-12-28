//! Client workspace session. Only the list projection is flat, never the replica.

use crate::{
    Error, Result, Uuid, VersionVector, WorkspaceEntryKind, WorkspaceReplica, WorkspaceWriter,
};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WorkspaceEntry {
    pub doc_id: Uuid,
    pub name: String,
    /// Includes deletion inherited from a folder in the workspace tree.
    pub trashed: bool,
}

pub struct WorkspaceDoc {
    replica: WorkspaceReplica,
    entries: Vec<WorkspaceEntry>,
}

impl WorkspaceDoc {
    pub fn new() -> Result<Self> {
        Ok(Self::from_replica(WorkspaceReplica::new_cloud()?))
    }

    /// Start from the server's history without creating another schema root.
    /// Before the first edit, persist the snapshot without a local writer.
    pub fn from_snapshot(snapshot: &[u8]) -> Result<Self> {
        Ok(Self::from_replica(WorkspaceReplica::from_snapshot(
            snapshot,
        )?))
    }

    /// Preserve account changes made before the first successful bootstrap.
    pub fn adopt_local(&mut self, local: &Self) -> Result<()> {
        self.edit(|replica| replica.adopt_entries(local.replica.view()))
    }

    /// Only a cloud checkpoint taken before the first local edit has no peer.
    /// A present peer always goes through strict local writer recovery.
    pub fn recover_checkpoint(
        snapshot: &[u8],
        version: &[u8],
        peer: Option<u64>,
        next: i32,
    ) -> Result<Self> {
        let doc = match peer {
            Some(peer) => Self::recover(snapshot, peer, next)?,
            None if next == 0 => Self::from_snapshot(snapshot)?,
            None => return Err(Error::Invalid("workspace writer")),
        };
        if VersionVector::decode(version).map_err(|_| Error::Invalid("workspace version"))?
            != doc.version()
        {
            return Err(Error::Invalid("workspace version"));
        }
        Ok(doc)
    }

    pub fn updates_since(&self, version: &VersionVector) -> Result<Vec<u8>> {
        self.replica.updates_since(version)
    }

    pub fn merge_remote(&mut self, update: &[u8]) -> Result<bool> {
        let changed = self.replica.merge_remote(update)?;
        if changed {
            self.entries = flat_notes(&self.replica);
        }
        Ok(changed)
    }

    /// Resume only the exact writer checkpoint held under the local storage lock.
    pub fn recover(snapshot: &[u8], peer: u64, next: i32) -> Result<Self> {
        let writer = WorkspaceWriter::new(peer, next)?;
        let replica = WorkspaceReplica::recover(Some(snapshot), [], Some(writer))?;
        if next == 0 || replica.writer_state() != writer {
            return Err(Error::Invalid("workspace writer"));
        }
        Ok(Self::from_replica(replica))
    }

    fn from_replica(replica: WorkspaceReplica) -> Self {
        let entries = flat_notes(&replica);
        Self { replica, entries }
    }

    pub fn snapshot(&self) -> Result<Vec<u8>> {
        self.replica.snapshot()
    }

    pub fn version(&self) -> VersionVector {
        self.replica.version()
    }

    pub fn writer(&self) -> (u64, i32) {
        let writer = self.replica.writer_state();
        (writer.peer_id(), writer.next_counter())
    }

    pub fn entries(&self) -> &[WorkspaceEntry] {
        &self.entries
    }

    pub fn entry(&self, id: Uuid) -> Option<&WorkspaceEntry> {
        self.entries.iter().find(|entry| entry.doc_id == id)
    }

    pub fn parse_title(value: &str) -> Result<&str> {
        crate::workspace::parse_entry_name(value)
    }

    pub fn add_note(&mut self, id: Uuid, name: &str) -> Result<WorkspaceEntry> {
        self.edit(|replica| replica.create_note(None, id, name))?;
        Ok(self.entry(id).expect("new root note is visible").clone())
    }

    pub fn rename(&mut self, id: Uuid, name: &str) -> Result<()> {
        self.entry(id).ok_or(Error::Invalid("missing note"))?;
        self.edit(|replica| replica.rename(id, name))
    }

    pub fn set_trashed(&mut self, id: Uuid, trashed: bool) -> Result<()> {
        self.entry(id).ok_or(Error::Invalid("missing note"))?;
        self.edit(|replica| {
            if trashed {
                replica.trash_entry(id)
            } else {
                replica.restore_entry(id)
            }
        })
    }

    fn edit(&mut self, action: impl FnOnce(&mut WorkspaceReplica) -> Result<()>) -> Result<()> {
        action(&mut self.replica)?;
        self.entries = flat_notes(&self.replica);
        Ok(())
    }
}

fn flat_notes(replica: &WorkspaceReplica) -> Vec<WorkspaceEntry> {
    replica
        .view()
        .entries
        .iter()
        .filter(|entry| entry.kind == WorkspaceEntryKind::Note)
        .map(|entry| WorkspaceEntry {
            doc_id: entry.id,
            name: entry.name.clone(),
            trashed: entry.in_trash,
        })
        .collect()
}
