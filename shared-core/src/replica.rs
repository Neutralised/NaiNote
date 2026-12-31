//! Replica layer for `NoteDoc`, providing wire validation, causal completeness,
//! trusted-checkpoint recovery, and asset reference extraction.
//!
//! `NoteReplica` never mutates its underlying `LoroDoc` through `&self`, so
//! `Arc<NoteReplica>` can be safely shared across concurrent server readers.

use std::collections::{BTreeMap, BTreeSet};

use loro::{ExportMode, LoroDoc};
use serde::{Deserialize, Serialize};

use crate::{
    AssetHash, Error, NoteView, Result, Uuid, VersionVector, WriterState, history, schema,
};

/// Bump whenever server-side operation or schema validation rules tighten so
/// older checkpoints trigger a one-time full history check on cold load.
pub const VALIDATOR_VERSION: i32 = 4;

/// One hidden asset reference inside a note: `unitId` for a hidden PDF page,
/// or `(unitId, blockId)` for a hidden Markdown image block.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HiddenRef {
    pub unit_id: Uuid,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub block_id: Option<Uuid>,
}

/// Aggregated visibility of an asset within a single note replica.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AssetUsage {
    pub required: bool,
    pub hidden_refs: BTreeSet<HiddenRef>,
}

pub type NoteAssets = BTreeMap<AssetHash, AssetUsage>;

/// Validated `schemaVersion = 1` note replica composed by `NoteDoc` on clients
/// and cached via `Arc<NoteReplica>` on the server.
pub struct NoteReplica {
    doc: LoroDoc,
    id: Uuid,
    assets: NoteAssets,
}

impl NoteReplica {
    pub const VALIDATOR_VERSION: i32 = VALIDATOR_VERSION;

    pub fn new() -> Result<Self> {
        Self::with_id(Uuid::now_v7())
    }

    pub fn with_id(id: Uuid) -> Result<Self> {
        schema::require_v7(id)?;
        let doc = LoroDoc::new();
        schema::initialize(&doc, id)?;
        Ok(Self {
            doc,
            id,
            assets: NoteAssets::new(),
        })
    }

    pub(crate) fn duplicate(&self) -> Result<Self> {
        let source = self.fork_loro();
        source
            .get_map("meta")
            .insert("docId", Uuid::now_v7().to_string())?;
        source.commit();
        let state = source.diff(&Default::default(), &source.state_frontiers())?;
        let doc = LoroDoc::new();
        schema::configure_note(&doc);
        doc.apply_diff(state)?;
        doc.commit();
        history::check(&doc, None)?;
        let (id, assets) = schema::validate_replica(&doc)?;
        Ok(Self { doc, id, assets })
    }

    /// Create an independent writable fork of this replica without mutating `self`.
    pub fn fork(&self) -> Self {
        Self {
            doc: self.fork_loro(),
            id: self.id,
            assets: self.assets.clone(),
        }
    }

    /// Fork an independent Loro document for authoring updates with NaiNote's
    /// rich-text styles. Export the edits and pass them to [`Self::merge`] for
    /// validation before they can affect this replica.
    pub fn fork_loro(&self) -> LoroDoc {
        let doc = self.doc.fork();
        schema::configure_note(&doc);
        doc
    }

    pub fn id(&self) -> Uuid {
        self.id
    }

    pub fn assets(&self) -> &NoteAssets {
        &self.assets
    }

    pub fn version(&self) -> VersionVector {
        self.doc.oplog_vv()
    }

    pub fn writer_state(&self) -> WriterState {
        self.writer_at(&self.version())
    }

    pub(crate) fn writer_at(&self, version: &VersionVector) -> WriterState {
        let peer_id = self.doc.peer_id();
        WriterState::unchecked(
            self.id,
            peer_id,
            version.get(&peer_id).copied().unwrap_or(0),
        )
    }

    pub fn snapshot(&self) -> Result<Vec<u8>> {
        Ok(self.doc.export(ExportMode::Snapshot)?)
    }

    pub fn updates_since(&self, version: &VersionVector) -> Result<Vec<u8>> {
        if version.values().any(|&counter| counter < 0) {
            return Err(Error::Invalid("version vector"));
        }
        Ok(self.doc.export(ExportMode::updates(version))?)
    }

    pub fn from_snapshot(snapshot: &[u8]) -> Result<Self> {
        Self::recover(Some(snapshot), [], None)
    }

    /// Recover from an untrusted snapshot and tail updates, scanning full history.
    pub fn recover<'a>(
        snapshot: Option<&[u8]>,
        updates: impl IntoIterator<Item = &'a [u8]>,
        writer: Option<WriterState>,
    ) -> Result<Self> {
        let (doc, inspected) = Self::load_and_inspect(snapshot, updates)?;
        let (id, assets) = inspected.into_replica()?;
        apply_writer(&doc, id, writer)?;
        Ok(Self { doc, id, assets })
    }

    /// Recover and project a `NoteView` in one pass for `NoteDoc`.
    pub(crate) fn recover_client<'a>(
        snapshot: Option<&[u8]>,
        updates: impl IntoIterator<Item = &'a [u8]>,
        writer: Option<WriterState>,
    ) -> Result<(Self, NoteView)> {
        let (doc, inspected) = Self::load_and_inspect(snapshot, updates)?;
        let (id, assets, view) = inspected.into_client_view()?;
        apply_writer(&doc, id, writer)?;
        Ok((Self { doc, id, assets }, view))
    }

    fn load_and_inspect<'a>(
        snapshot: Option<&[u8]>,
        updates: impl IntoIterator<Item = &'a [u8]>,
    ) -> Result<(LoroDoc, schema::InspectedNote)> {
        let doc = LoroDoc::new();
        schema::configure_note(&doc);
        if let Some(snapshot) = snapshot {
            import_complete(&doc, snapshot)?;
        }
        for update in updates {
            import_complete(&doc, update)?;
        }
        history::check(&doc, None)?;
        let inspected = schema::inspect(&doc)?;
        Ok((doc, inspected))
    }

    /// Recover from a server-generated trusted checkpoint (matching `VALIDATOR_VERSION`),
    /// checking operation history only for the tail updates after the checkpoint.
    pub fn recover_trusted<'a>(
        trusted_snapshot: &[u8],
        expected_snapshot_version: &VersionVector,
        updates: impl IntoIterator<Item = &'a [u8]>,
        writer: Option<WriterState>,
    ) -> Result<Self> {
        let baseline = LoroDoc::new();
        schema::configure_note(&baseline);
        import_complete(&baseline, trusted_snapshot)?;
        if baseline.is_shallow() {
            return Err(Error::Invalid("incomplete note history"));
        }
        if !crate::protocol::version_eq(&baseline.oplog_vv(), expected_snapshot_version) {
            return Err(Error::Invalid("checkpoint version mismatch"));
        }
        let (base_id, base_assets) = schema::validate_replica(&baseline)?;

        let mut iter = updates.into_iter().peekable();
        if iter.peek().is_none() {
            apply_writer(&baseline, base_id, writer)?;
            return Ok(Self {
                doc: baseline,
                id: base_id,
                assets: base_assets,
            });
        }

        let doc = baseline.fork();
        schema::configure_note(&doc);
        for update in iter {
            import_complete(&doc, update)?;
        }
        history::check(&doc, Some(&baseline))?;
        let (id, assets) = schema::validate_replica(&doc)?;
        if id != base_id {
            return Err(Error::WrongDocument);
        }
        apply_writer(&doc, id, writer)?;
        Ok(Self { doc, id, assets })
    }

    pub fn merge(&mut self, bytes: &[u8]) -> Result<bool> {
        let mut changed = false;
        self.merge_with(bytes, |_, _, _| {
            changed = true;
            Ok::<_, Error>(())
        })?;
        Ok(changed)
    }

    /// Server-side single-fork merge: forks `self` once, validates `bytes` against `self`,
    /// and returns the merged replica directly (`Ok(None)` if `bytes` adds no new operations).
    pub fn merge_to_fork(&self, bytes: &[u8]) -> Result<Option<Self>> {
        let Some((candidate, _, inspected)) = self.prepare_merge_candidate(bytes)? else {
            return Ok(None);
        };
        let (doc_id, assets) = inspected.into_replica()?;
        if doc_id != self.id {
            return Err(Error::WrongDocument);
        }
        Ok(Some(Self {
            doc: candidate,
            id: self.id,
            assets,
        }))
    }

    /// Server-side single-fork batch catch-up over contiguous tail updates.
    pub fn merge_updates_to_fork<'a>(
        &self,
        updates: impl IntoIterator<Item = &'a [u8]>,
    ) -> Result<Self> {
        let candidate = self.fork_loro();
        for update in updates {
            import_complete(&candidate, update)?;
        }
        if crate::protocol::version_eq(&candidate.oplog_vv(), &self.version()) {
            return Ok(Self {
                doc: candidate,
                id: self.id,
                assets: self.assets.clone(),
            });
        }
        history::check(&candidate, Some(&self.doc))?;
        let (doc_id, assets) = schema::inspect(&candidate)?.into_replica()?;
        if doc_id != self.id {
            return Err(Error::WrongDocument);
        }
        Ok(Self {
            doc: candidate,
            id: self.id,
            assets,
        })
    }

    /// Validate an incoming update or snapshot in isolation, invoke `persist` with
    /// the resulting asset references and version vector, and commit to memory only if
    /// persistence succeeds. Duplicate updates skip `persist`.
    pub fn merge_with<E: From<Error>>(
        &mut self,
        bytes: &[u8],
        persist: impl FnOnce(&NoteAssets, &VersionVector, WriterState) -> std::result::Result<(), E>,
    ) -> std::result::Result<(), E> {
        let Some((_, version, inspected)) = self.prepare_merge_candidate(bytes)? else {
            return Ok(());
        };
        let (doc_id, assets) = inspected.into_replica()?;
        if doc_id != self.id {
            return Err(Error::WrongDocument.into());
        }
        persist(&assets, &version, self.writer_at(&version))?;
        import_complete(&self.doc, bytes)?;
        self.assets = assets;
        Ok(())
    }

    pub(crate) fn merge_client_with<E: From<Error>>(
        &mut self,
        bytes: &[u8],
        checkpoint: bool,
        persist: impl FnOnce(
            &NoteView,
            &VersionVector,
            WriterState,
            Option<Vec<u8>>,
            &NoteAssets,
        ) -> std::result::Result<(), E>,
    ) -> std::result::Result<Option<NoteView>, E> {
        let Some((candidate, version, inspected)) = self.prepare_merge_candidate(bytes)? else {
            return Ok(None);
        };
        let (doc_id, assets, view) = inspected.into_client_view()?;
        if doc_id != self.id {
            return Err(Error::WrongDocument.into());
        }
        let snapshot = checkpoint
            .then(|| candidate.export(ExportMode::Snapshot))
            .transpose()
            .map_err(Error::from)?;
        persist(&view, &version, self.writer_at(&version), snapshot, &assets)?;
        import_complete(&self.doc, bytes)?;
        self.assets = assets;
        Ok(Some(view))
    }

    fn prepare_merge_candidate(
        &self,
        bytes: &[u8],
    ) -> Result<Option<(LoroDoc, VersionVector, schema::InspectedNote)>> {
        let candidate = self.fork_loro();
        import_complete(&candidate, bytes)?;
        let before = self.version();
        let version = candidate.oplog_vv();
        if crate::protocol::version_eq(&version, &before) {
            return Ok(None);
        }
        history::check(&candidate, Some(&self.doc))?;
        let inspected = schema::inspect(&candidate)?;
        Ok(Some((candidate, version, inspected)))
    }

    pub(crate) fn raw_doc(&self) -> &LoroDoc {
        &self.doc
    }

    pub(crate) fn edit_doc<T>(
        &mut self,
        refresh_unit_assets: bool,
        action: impl FnOnce(&LoroDoc) -> Result<T>,
        on_rollback: impl FnOnce(&LoroDoc),
    ) -> Result<T> {
        let before = self.doc.oplog_frontiers();
        let outcome = action(&self.doc).and_then(|val| {
            self.doc.commit();
            let next_assets = if refresh_unit_assets {
                Some(schema::extract_note_assets(&self.doc)?)
            } else {
                None
            };
            Ok((val, next_assets))
        });
        match outcome {
            Ok((val, next_assets)) => {
                if let Some(assets) = next_assets {
                    self.assets = assets;
                }
                Ok(val)
            }
            Err(err) => {
                self.doc.commit();
                if self.doc.oplog_frontiers() != before {
                    let restored = self.doc.fork_at(&before)?;
                    schema::configure_note(&restored);
                    restored.set_peer_id(self.doc.peer_id())?;
                    on_rollback(&restored);
                    self.doc = restored;
                }
                Err(err)
            }
        }
    }

    /// A newly appended visible page adds one reference without changing any hidden ones.
    pub(crate) fn require_asset(&mut self, hash: AssetHash) {
        self.assets.entry(hash).or_default().required = true;
    }

    pub(crate) fn refresh_unit_assets(&mut self) -> Result<()> {
        self.assets = schema::extract_note_assets(&self.doc)?;
        Ok(())
    }
}

pub(crate) fn import_complete(doc: &LoroDoc, bytes: &[u8]) -> Result<()> {
    if doc.import(bytes)?.pending.is_some() {
        return Err(Error::MissingDependencies);
    }
    Ok(())
}

fn apply_writer(doc: &LoroDoc, id: Uuid, writer: Option<WriterState>) -> Result<()> {
    if let Some(writer) = writer {
        if writer.doc_id() != id {
            return Err(Error::WrongDocument);
        }
        if doc.oplog_vv().get(&writer.peer_id()).copied().unwrap_or(0) == writer.next_counter() {
            doc.set_peer_id(writer.peer_id())?;
        }
    }
    Ok(())
}
