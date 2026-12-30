//! Client workspace session backed by the replica's ordered tree projection.
use crate::{
    Error, Result, Uuid, VersionVector, WorkspaceReplica, WorkspaceTreeEntry, WorkspaceWriter,
};

pub struct WorkspaceDoc {
    replica: WorkspaceReplica,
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
        self.replica.adopt_entries(local.replica.view())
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
        self.replica.merge_remote(update)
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
        Self { replica }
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

    pub fn entries(&self) -> &[WorkspaceTreeEntry] {
        &self.replica.view().entries
    }

    pub fn entry(&self, id: Uuid) -> Option<&WorkspaceTreeEntry> {
        self.replica.view().get(id)
    }

    pub fn parse_title(value: &str) -> Result<&str> {
        crate::workspace::parse_entry_name(value)
    }

    fn check_parent(&self, parent: Option<Uuid>) -> Result<()> {
        if let Some(id) = parent
            && self.entry(id).is_some_and(|e| e.in_trash)
        {
            return Err(Error::Invalid("destination is in trash"));
        }
        Ok(())
    }

    pub fn add_note(
        &mut self,
        id: Uuid,
        name: &str,
        parent: Option<Uuid>,
    ) -> Result<&WorkspaceTreeEntry> {
        self.check_parent(parent)?;
        self.replica.create_note(parent, id, name)?;
        Ok(self.entry(id).expect("new note is visible"))
    }

    pub fn create_folder(&mut self, parent: Option<Uuid>, name: &str) -> Result<Uuid> {
        self.check_parent(parent)?;
        self.replica.create_folder(parent, name)
    }

    pub fn move_entry(&mut self, id: Uuid, parent: Option<Uuid>) -> Result<()> {
        self.check_parent(parent)?;
        if self.entry(id).is_some_and(|e| e.in_trash) {
            return Err(Error::Invalid("restore before moving"));
        }
        self.replica.move_entry(id, parent, None)
    }

    pub fn rename(&mut self, id: Uuid, name: &str) -> Result<()> {
        self.replica.rename(id, name)
    }

    pub fn set_trashed(&mut self, id: Uuid, trashed: bool) -> Result<()> {
        if trashed {
            self.replica.trash_entry(id)
        } else {
            self.replica.restore_entry(id)
        }
    }
}
