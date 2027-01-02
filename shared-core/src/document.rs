use std::collections::BTreeMap;

use loro::{ID, LoroDoc, LoroMap, UndoManager};

use crate::{
    AssetHash, Eraser, Error, InkRange, InkUpdate, NoteReplica, NoteView, PageKind, Pen, Points,
    Result, Rotation, Uuid, VersionVector, ink::Gesture, schema,
};

/// Store this alongside the log position in the same local transaction.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct WriterState {
    doc_id: Uuid,
    peer_id: u64,
    next_counter: i32,
}

impl WriterState {
    /// Parse the record read from local storage before opening a session.
    pub fn new(doc_id: Uuid, peer_id: u64, next_counter: i32) -> Result<Self> {
        schema::require_v7(doc_id)?;
        if peer_id == u64::MAX || next_counter < 0 {
            return Err(Error::Invalid("writer state"));
        }
        Ok(Self {
            doc_id,
            peer_id,
            next_counter,
        })
    }

    pub(crate) const fn unchecked(doc_id: Uuid, peer_id: u64, next_counter: i32) -> Self {
        Self {
            doc_id,
            peer_id,
            next_counter,
        }
    }

    pub fn doc_id(self) -> Uuid {
        self.doc_id
    }

    pub fn peer_id(self) -> u64 {
        self.peer_id
    }

    pub fn next_counter(self) -> i32 {
        self.next_counter
    }
}

/// One editable client session composing a validated `NoteReplica` with local
/// undo history and in-progress eraser gesture state.
pub struct NoteDoc {
    history: UndoManager,
    gesture: Option<Gesture>,
    replica: NoteReplica,
    asset_revision: u64,
    // Reuse the projection already parsed when accepting a snapshot or update.
    imported_view: Option<NoteView>,
}

impl NoteDoc {
    pub fn new() -> Result<Self> {
        Ok(Self::from_replica(NoteReplica::new()?))
    }

    fn from_replica(replica: NoteReplica) -> Self {
        Self {
            history: local_history(replica.raw_doc()),
            gesture: None,
            asset_revision: 0,
            replica,
            imported_view: None,
        }
    }

    /// Session-local invalidation token, never persisted or compared between writers.
    /// Hosts can skip serializing all references on every pen stroke.
    pub fn asset_revision(&self) -> u64 {
        self.asset_revision
    }

    pub fn replica(&self) -> &NoteReplica {
        &self.replica
    }

    pub fn id(&self) -> Uuid {
        self.replica.id()
    }

    pub fn view(&self) -> Result<NoteView> {
        match &self.imported_view {
            Some(view) => Ok(view.clone()),
            None => schema::view(self.replica.raw_doc()),
        }
    }

    /// Current order, visibility and paper metadata only. Stroke lists are intentionally empty.
    pub fn page_layout(&self) -> Result<NoteView> {
        schema::page_layout(self.replica.raw_doc())
    }

    /// Project one page, including soft-deleted pages, without decoding other pages' ink.
    pub fn page_view(&self, unit_id: Uuid) -> Result<crate::Page> {
        self.writing_page(unit_id, false)
    }

    pub fn version(&self) -> VersionVector {
        self.replica.version()
    }

    pub fn writer_state(&self) -> WriterState {
        self.replica.writer_state()
    }

    pub fn snapshot(&self) -> Result<Vec<u8>> {
        self.replica.snapshot()
    }

    /// Use an empty version vector for the first upload of a new note.
    pub fn updates_since(&self, version: &VersionVector) -> Result<Vec<u8>> {
        self.replica.updates_since(version)
    }

    /// Copy the materialized state into a fresh history. Keep internal IDs so
    /// links, masks and chapter layouts still refer to the same objects within
    /// the copy. Only the temporary fork sees a rewrite of immutable meta.docId.
    pub fn duplicate(&self) -> Result<Self> {
        self.require_idle()?;
        Ok(Self::from_replica(self.replica.duplicate()?))
    }

    /// Start an independent replica with a fresh writer identity.
    pub fn from_snapshot(snapshot: &[u8]) -> Result<Self> {
        Self::recover(Some(snapshot), [], None)
    }

    /// Replay the local log in storage order. Supply a writer only when
    /// restarting the same exclusively locked, continuous local history.
    /// Pass None for backups and device copies, even if counters match.
    pub fn recover<'a>(
        snapshot: Option<&[u8]>,
        updates: impl IntoIterator<Item = &'a [u8]>,
        writer: Option<WriterState>,
    ) -> Result<Self> {
        let (replica, view) = NoteReplica::recover_client(snapshot, updates, writer)?;
        let history = local_history(replica.raw_doc());
        Ok(Self {
            history,
            gesture: None,
            asset_revision: 0,
            replica,
            imported_view: Some(view),
        })
    }

    /// In-memory merge for sessions without a backing store.
    pub fn merge(&mut self, bytes: &[u8]) -> Result<()> {
        self.merge_with(bytes, |_, _, _| Ok(()))
    }

    /// Validate a snapshot or update in isolation, then let the host persist
    /// the input bytes, asset references, version and writer in one transaction.
    /// A failed save leaves the session unchanged. Retries of committed data
    /// skip the callback. The original document retains its subscriptions.
    pub fn merge_with<E: From<Error>>(
        &mut self,
        bytes: &[u8],
        persist: impl FnOnce(&NoteView, &VersionVector, WriterState) -> std::result::Result<(), E>,
    ) -> std::result::Result<(), E> {
        self.merge_with_checkpoint(bytes, false, |view, version, writer, _, _| {
            persist(view, version, writer)
        })
    }

    /// Include a snapshot of the validated candidate when a host must compact
    /// in the same transaction (for example, to fit Android's cursor window).
    pub fn merge_with_checkpoint<E: From<Error>>(
        &mut self,
        bytes: &[u8],
        checkpoint: bool,
        persist: impl FnOnce(
            &NoteView,
            &VersionVector,
            WriterState,
            Option<Vec<u8>>,
            &crate::NoteAssets,
        ) -> std::result::Result<(), E>,
    ) -> std::result::Result<(), E> {
        self.require_idle()?;
        if let Some(view) = self.replica.merge_client_with(bytes, checkpoint, persist)? {
            self.asset_revision += 1;
            self.imported_view = Some(view);
        }
        Ok(())
    }

    pub fn add_page(&mut self, kind: PageKind) -> Result<Uuid> {
        self.insert_page(kind, None)
    }

    /// Insert immediately after a visible top-level unit, or append when absent.
    pub fn insert_page(&mut self, kind: PageKind, after: Option<Uuid>) -> Result<Uuid> {
        let asset = match &kind {
            PageKind::Pdf(source) => Some(AssetHash::parse(source.hash())?),
            PageKind::Canvas(_) => None,
        };
        let id = self.edit(false, |doc| {
            schema::insert_page(doc, kind, crate::markdown::page_position(doc, after)?)
        })?;
        if let Some(hash) = asset {
            self.replica.require_asset(hash);
            self.asset_revision += 1;
        }
        Ok(id)
    }

    /// Move one top-level page or whole chapter to a visible unit index.
    pub fn move_unit(&mut self, unit_id: Uuid, to: usize) -> Result<()> {
        let units = self.replica.raw_doc().get_movable_list("units");
        let mut visible = Vec::new();
        let mut from = None;
        for (index, page) in schema::maps(&units).enumerate() {
            let page = page?;
            let hidden = !schema::child_map(&page, "hiddenBy")?.is_empty();
            if schema::id(&page, "unitId")? == unit_id {
                if hidden {
                    return Err(Error::HiddenPage(unit_id));
                }
                from = Some(index);
            }
            if !hidden {
                visible.push(index);
            }
        }
        let from = from.ok_or(Error::PageNotFound(unit_id))?;
        let &target = visible.get(to).ok_or(Error::Invalid("page position"))?;
        if from != target {
            self.edit(false, |_| Ok(units.mov(from, target)?))?;
        }
        Ok(())
    }

    pub fn set_rotation(&mut self, unit_id: Uuid, rotation: Rotation) -> Result<()> {
        let page = self.visible_page(unit_id)?;
        self.edit(
            false,
            |_| Ok(page.insert("extraRotation", rotation as u16)?),
        )
    }

    /// Return the deletion ID so this action can be undone independently.
    pub fn delete_page(&mut self, unit_id: Uuid) -> Result<Uuid> {
        let page = self.visible_page(unit_id)?;
        let hidden = schema::child_map(&page, "hiddenBy")?;
        let delete_id = Uuid::now_v7();
        self.edit(true, |_| {
            hidden.insert(&delete_id.to_string(), true)?;
            Ok(delete_id)
        })
    }

    pub fn undo_delete(&mut self, unit_id: Uuid, delete_id: Uuid) -> Result<()> {
        let hidden = schema::child_map(&self.page(unit_id)?, "hiddenBy")?;
        let key = delete_id.to_string();
        if hidden.get(&key).is_none() {
            return Ok(());
        }
        self.edit(true, |_| Ok(hidden.delete(&key)?))
    }

    /// Remove all currently observed deletion reasons. Concurrent deletes survive.
    pub fn restore_page(&mut self, unit_id: Uuid) -> Result<()> {
        let hidden = schema::child_map(&self.page(unit_id)?, "hiddenBy")?;
        if hidden.is_empty() {
            return Ok(());
        }
        // LoroMap::clear also emits deletes for old tombstones.
        self.edit(true, |_| {
            for key in hidden.keys() {
                hidden.delete(&key)?;
            }
            Ok(())
        })
    }

    pub fn add_stroke(&mut self, unit_id: Uuid, points: Points, pen: Pen) -> Result<Uuid> {
        let ink = schema::ink(&self.writing_layers(unit_id, true)?[0])?;
        self.edit(false, |doc| schema::append_stroke(doc, &ink, points, pen))
    }

    /// Select visible strokes on a page whose visible centreline lies at least 50%
    /// inside the closed lasso polygon.
    pub fn lasso_select(
        &self,
        unit_id: Uuid,
        polygon: &[[f64; 2]],
    ) -> Result<crate::LassoSelection> {
        let page = self.writing_page(unit_id, true)?;
        crate::ink::lasso_select(&page, polygon)
    }

    /// Translate selected visible strokes on a page in one atomic Loro transaction,
    /// clamping the drop inside `[0, 1] x [0, page_height]`.
    pub fn translate_strokes(
        &mut self,
        unit_id: Uuid,
        object_ids: &[Uuid],
        dx: f64,
        dy: f64,
    ) -> Result<Vec<crate::Stroke>> {
        if !dx.is_finite() || !dy.is_finite() {
            return Err(Error::Invalid("translation delta"));
        }
        if object_ids.is_empty() {
            return Err(Error::Invalid("empty selection"));
        }
        let page = self.writing_page(unit_id, true)?;
        let mut wanted: std::collections::BTreeSet<Uuid> = object_ids.iter().copied().collect();
        let mut selected = Vec::with_capacity(wanted.len());
        for stroke in &page.strokes {
            if wanted.contains(&stroke.object_id) {
                if !stroke.is_visible() {
                    return Err(Error::Invalid("cannot move hidden stroke"));
                }
                selected.push(stroke);
            }
        }
        if selected.len() != wanted.len() {
            let found: std::collections::BTreeSet<Uuid> =
                selected.iter().map(|s| s.object_id).collect();
            let missing = wanted.difference(&found).next().copied().unwrap();
            return Err(Error::StrokeNotFound(missing));
        }
        let Some(bounds) = crate::ink::visible_bounds(&selected) else {
            return Ok(vec![]);
        };
        let [dx, dy] = crate::ink::clamp_translation(bounds, page.kind.height(), dx, dy);
        if dx == 0.0 && dy == 0.0 {
            return Ok(vec![]);
        }
        let mut targets = Vec::with_capacity(wanted.len());
        for layer in self.writing_layers(unit_id, true)? {
            let ink = schema::ink(&layer)?;
            for stroke in schema::maps(&ink) {
                let stroke = stroke?;
                if wanted.remove(&schema::id(&stroke, "objectId")?) {
                    let (scale, angle, tx, ty) = schema::read_transform(&stroke)?;
                    let value = schema::make_transform(scale, angle, tx + dx, ty + dy);
                    targets.push((stroke, value));
                    if wanted.is_empty() {
                        break;
                    }
                }
            }
        }
        self.edit(false, |_| {
            let mut updated = Vec::with_capacity(targets.len());
            for (stroke, value) in &targets {
                stroke.insert("transform", value.clone())?;
                if let Some(projected) = schema::read_stroke(stroke)? {
                    updated.push(projected);
                }
            }
            Ok(updated)
        })
    }

    /// Start a gesture and hand the renderer the same page samples used for hit testing.
    pub fn begin_erase(
        &mut self,
        page: Uuid,
        mode: Eraser,
        radius: f64,
    ) -> Result<Vec<crate::Stroke>> {
        self.require_idle()?;
        if !radius.is_finite() || radius <= 0. {
            return Err(Error::Invalid("eraser radius"));
        }
        let mut source = self.writing_page(page, true)?;
        source.strokes.retain(|s| mode.filter.matches(s));
        self.gesture = Some(Gesture::new(&source, mode, radius));
        Ok(source.strokes)
    }

    /// The optional viewport is [left, top, right, bottom] in intrinsic page units.
    /// Extend one gesture without writing to Loro until the final batch. A
    /// cancelled gesture restores the original projection and leaves redo intact.
    pub fn erase_batch(
        &mut self,
        page: Uuid,
        mode: Eraser,
        radius: f64,
        window: Option<[f64; 4]>,
        batch: &Points,
        finish: bool,
    ) -> Result<(Vec<InkUpdate>, usize)> {
        if let Some([l, t, r, b]) = window
            && (!(l < r && t < b) || ![l, t, r, b].iter().all(|v| v.is_finite()))
        {
            return Err(Error::Invalid("eraser window"));
        }
        if self.gesture.is_none() {
            self.begin_erase(page, mode, radius)?;
        }
        let gesture = self.gesture.as_mut().unwrap();
        if gesture.page != page || gesture.mode != mode || gesture.radius != radius {
            return Err(Error::Invalid("eraser changed during gesture"));
        }
        let changes = gesture.extend(batch, window);
        let count = gesture.hits.len();
        if finish {
            let gesture = self.gesture.take().unwrap();
            if count != 0 {
                self.erase_ranges(page, gesture.hits)?;
            }
        }
        Ok((changes, count))
    }

    pub fn cancel_erase(&mut self) -> Vec<InkUpdate> {
        self.gesture
            .take()
            .map(Gesture::rollback)
            .unwrap_or_default()
    }

    fn require_idle(&self) -> Result<()> {
        if self.gesture.is_some() {
            return Err(Error::Invalid("unfinished erase"));
        }
        Ok(())
    }

    /// Hide complete objects by ID, including any previously separated parts.
    pub fn erase_strokes(&mut self, unit_id: Uuid, object_ids: &[Uuid]) -> Result<Uuid> {
        self.erase(unit_id, object_ids.iter().map(|&id| (id, None)).collect())
    }

    /// One gesture across multiple strokes. Validate all targets before writing.
    pub fn erase_ranges(
        &mut self,
        unit_id: Uuid,
        hits: BTreeMap<Uuid, Vec<InkRange>>,
    ) -> Result<Uuid> {
        self.erase(
            unit_id,
            hits.into_iter().map(|(id, r)| (id, Some(r))).collect(),
        )
    }

    fn erase(
        &mut self,
        unit_id: Uuid,
        mut remaining: BTreeMap<Uuid, Option<Vec<InkRange>>>,
    ) -> Result<Uuid> {
        if remaining.is_empty() {
            return Err(Error::Invalid("empty eraser gesture"));
        }
        let mut targets = Vec::new();
        for layer in self.writing_layers(unit_id, true)? {
            let ink = schema::ink(&layer)?;
            for stroke in schema::maps(&ink) {
                let stroke = stroke?;
                if let Some(ranges) = remaining.remove(&schema::id(&stroke, "objectId")?) {
                    let masks = schema::child_map(&stroke, "erasedSpans")?;
                    let points = schema::points(&stroke.get_value())?;
                    if !masks.is_empty() {
                        let visible = schema::read_masks(&masks, &points)?
                            .visible_ranges(schema::domain_end(&points));
                        if visible.is_empty()
                            || ranges.as_ref().is_some_and(|ranges| {
                                !ranges.iter().any(|r| {
                                    visible.iter().any(|v| v.start < r.end && r.start < v.end)
                                })
                            })
                        {
                            return Err(Error::Invalid("already erased stroke"));
                        }
                    }
                    let value = match ranges {
                        Some(r) => schema::encode_ranges(&points, r)?,
                        None => schema::full_span(&points),
                    };
                    targets.push((masks, value));
                    if remaining.is_empty() {
                        break;
                    }
                }
            }
        }
        if let Some((&missing, _)) = remaining.first_key_value() {
            return Err(Error::StrokeNotFound(missing));
        }
        let erase_id = Uuid::now_v7();
        let key = erase_id.to_string();
        self.edit(false, |_| {
            for (masks, span) in targets {
                masks.insert(&key, span)?;
            }
            Ok(erase_id)
        })
    }

    pub fn undo_erase(&mut self, unit_id: Uuid, erase_id: Uuid) -> Result<()> {
        let key = erase_id.to_string();
        let mut targets = Vec::new();
        for layer in self.writing_layers(unit_id, false)? {
            let ink = schema::ink(&layer)?;
            for stroke in schema::maps(&ink) {
                let masks = schema::child_map(&stroke?, "erasedSpans")?;
                if masks.get(&key).is_some() {
                    targets.push(masks);
                }
            }
        }
        if targets.is_empty() {
            return Ok(());
        }
        self.edit(false, |_| {
            for masks in targets {
                masks.delete(&key)?;
            }
            Ok(())
        })
    }

    pub fn can_undo(&self) -> bool {
        self.history.can_undo()
    }
    pub fn can_redo(&self) -> bool {
        self.history.can_redo()
    }

    /// Read only the visibility maps changed by Loro's compensating operations.
    /// The editor uses this after seeding pages and clearing their history.
    pub fn ink_history(&mut self, redo: bool) -> Result<Vec<InkUpdate>> {
        Ok(self
            .stroke_history(redo)?
            .into_iter()
            .map(|(unit_id, stroke)| InkUpdate {
                unit_id,
                object_id: stroke.object_id,
                visible: stroke.visible_ranges(),
            })
            .collect())
    }

    /// Undo or redo and project just the affected strokes for renderers that need geometry.
    /// Page operations have no stroke changes.
    pub fn stroke_history(&mut self, redo: bool) -> Result<Vec<(Uuid, crate::Stroke)>> {
        let before = self.writer_state();
        let moved = if redo { self.redo()? } else { self.undo()? };
        if !moved {
            return Ok(vec![]);
        }
        let start = ID::new(before.peer_id, before.next_counter);
        let count = (self.writer_state().next_counter - before.next_counter) as usize;
        let doc = self.replica.raw_doc();
        let changed = doc.try_get_changed_containers_in(start, count)?;
        let mut updates = Vec::new();
        let mut chapter_layers = std::collections::HashMap::new();
        for container in changed {
            if let Some(update) = schema::history_stroke(doc, &container, &mut chapter_layers)? {
                updates.push(update);
            }
        }
        updates.sort_unstable_by_key(|(_, stroke)| stroke.object_id);
        updates.dedup_by_key(|(_, stroke)| stroke.object_id);
        Ok(updates)
    }

    pub fn undo(&mut self) -> Result<bool> {
        self.step_history(false)
    }

    pub fn redo(&mut self) -> Result<bool> {
        self.step_history(true)
    }

    fn step_history(&mut self, redo: bool) -> Result<bool> {
        self.require_idle()?;
        self.imported_view = None;
        let before = self.writer_state();
        let moved = if redo {
            self.history.redo()?
        } else {
            self.history.undo()?
        };
        if moved {
            let count = (self.writer_state().next_counter - before.next_counter) as usize;
            if count > 0 {
                let start = ID::new(before.peer_id, before.next_counter);
                let doc = self.replica.raw_doc();
                let changed = doc.try_get_changed_containers_in(start, count)?;
                if changed
                    .iter()
                    .any(|cid| schema::container_may_affect_assets(doc, cid))
                {
                    self.replica.refresh_unit_assets()?;
                    self.asset_revision += 1;
                }
            }
        }
        Ok(moved)
    }

    /// Forget local actions after seeding a document. No replicated data changes.
    pub fn clear_history(&mut self) {
        self.history.clear();
    }

    pub(crate) fn unit(&self, unit_id: Uuid) -> Result<LoroMap> {
        for page in schema::maps(&self.replica.raw_doc().get_movable_list("units")) {
            let page = page?;
            if schema::id(&page, "unitId")? == unit_id {
                return Ok(page);
            }
        }
        Err(Error::PageNotFound(unit_id))
    }

    fn page(&self, unit_id: Uuid) -> Result<LoroMap> {
        let page = self.unit(unit_id)?;
        if schema::string(&page.get_value()["kind"])? == "markdownSection" {
            return Err(Error::Invalid("expected a page"));
        }
        Ok(page)
    }

    fn visible_page(&self, unit_id: Uuid) -> Result<LoroMap> {
        let page = self.page(unit_id)?;
        if !schema::child_map(&page, "hiddenBy")?.is_empty() {
            return Err(Error::HiddenPage(unit_id));
        }
        Ok(page)
    }

    pub(crate) fn edit<T>(
        &mut self,
        refresh_unit_assets: bool,
        action: impl FnOnce(&LoroDoc) -> Result<T>,
    ) -> Result<T> {
        self.require_idle()?;
        self.imported_view = None;
        let history = &mut self.history;
        let result = self
            .replica
            .edit_doc(refresh_unit_assets, action, |restored| {
                *history = local_history(restored)
            })?;
        if refresh_unit_assets {
            self.asset_revision += 1;
        }
        Ok(result)
    }
}

fn local_history(doc: &LoroDoc) -> UndoManager {
    let mut history = UndoManager::new(doc);
    history.add_exclude_origin_prefix("init");
    history.add_exclude_origin_prefix("layout");
    history.set_merge_interval(0);
    history
}
