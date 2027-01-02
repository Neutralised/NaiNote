//! Android bindings for the shared single-writer session. No Android-side wire schema.
#![cfg(not(target_arch = "wasm32"))]

use shared_core::{
    Canvas, Error, NoteDoc, PageKind, PdfSource, Pen, Points, Rotation, Uuid, VersionVector,
    WireVersion, WriterState, version_eq, version_leq,
};
use std::collections::{BTreeMap, HashMap};
use std::sync::{Arc, Mutex, MutexGuard};

uniffi::setup_scaffolding!();

#[derive(Debug, thiserror::Error, uniffi::Error)]
pub enum CoreError {
    #[error("invalid {reason}")]
    Invalid { reason: String },
    #[error("unsupported schema {version}")]
    UnsupportedSchema { version: i64 },
    #[error("unsupported {feature}")]
    UnsupportedFeature { feature: String },
    #[error("missing dependencies")]
    MissingDependencies,
    #[error("wrong document")]
    WrongDocument,
    #[error("immutable {field}")]
    Immutable { field: String },
    #[error("unknown page {id}")]
    PageNotFound { id: String },
    #[error("hidden page {id}")]
    HiddenPage { id: String },
    #[error("unknown stroke {id}")]
    StrokeNotFound { id: String },
    #[error("target version or scope changed")]
    VersionChanged,
    #[error("core failure: {reason}")]
    Failure { reason: String },
}

impl From<Error> for CoreError {
    fn from(error: Error) -> Self {
        match error {
            Error::Invalid(reason) => Self::Invalid {
                reason: reason.into(),
            },
            Error::UnsupportedSchema(version) => Self::UnsupportedSchema { version },
            Error::UnsupportedFeature(feature) => Self::UnsupportedFeature {
                feature: feature.into(),
            },
            Error::MissingDependencies => Self::MissingDependencies,
            Error::WrongDocument => Self::WrongDocument,
            Error::Immutable(field) => Self::Immutable {
                field: field.into(),
            },
            Error::PageNotFound(id) => Self::PageNotFound { id: id.to_string() },
            Error::HiddenPage(id) => Self::HiddenPage { id: id.to_string() },
            Error::StrokeNotFound(id) => Self::StrokeNotFound { id: id.to_string() },
            Error::PermissionDenied(field) => Self::Invalid {
                reason: field.into(),
            },
            Error::FileTooLarge { size, limit } => Self::Invalid {
                reason: format!("file size {size} exceeds limit {limit}"),
            },
            Error::VersionChanged => Self::VersionChanged,
            Error::Loro(_) | Error::Encode(_) => Self::Failure {
                reason: error.to_string(),
            },
        }
    }
}

type Result<T> = std::result::Result<T, CoreError>;

fn id(text: &str) -> Result<Uuid> {
    Ok(shared_core::parse_id(text)?)
}

#[derive(uniffi::Record)]
pub struct Writer {
    pub doc_id: String,
    pub peer_id: u64,
    pub next_counter: i32,
}

impl From<WriterState> for Writer {
    fn from(w: WriterState) -> Self {
        Self {
            doc_id: w.doc_id().to_string(),
            peer_id: w.peer_id(),
            next_counter: w.next_counter(),
        }
    }
}

/// Called under the NoteSession lock. The host must finish its transaction
/// before returning and must not re-enter the session from this callback.
#[uniffi::export(callback_interface)]
pub trait RemoteCommit: Send + Sync {
    fn save(
        &self,
        version: Vec<u8>,
        writer: Writer,
        pages: u32,
        snapshot: Option<Vec<u8>>,
        assets: HashMap<String, bool>,
    ) -> bool;
}

#[derive(uniffi::Enum)]
pub enum Paper {
    Blank {
        height: f64,
    },
    Pdf {
        hash: String,
        page_index: u32,
        view_box: Vec<f64>,
        user_unit: f64,
        rotation: i32,
    },
}

impl TryFrom<Paper> for PageKind {
    type Error = Error;
    fn try_from(paper: Paper) -> shared_core::Result<Self> {
        Ok(match paper {
            Paper::Blank { height } => Self::Canvas(Canvas::new(height)?),
            Paper::Pdf {
                hash,
                page_index,
                view_box,
                user_unit,
                rotation,
            } => Self::Pdf(PdfSource::new(
                hash,
                page_index,
                view_box
                    .try_into()
                    .map_err(|_| Error::Invalid("view box"))?,
                user_unit,
                Rotation::try_from(i64::from(rotation))?,
            )?),
        })
    }
}

#[derive(uniffi::Enum)]
pub enum EraseFilter {
    All,
    NormalOnly,
    MultiplyOnly,
}

impl From<EraseFilter> for shared_core::EraseFilter {
    fn from(filter: EraseFilter) -> Self {
        match filter {
            EraseFilter::All => Self::All,
            EraseFilter::NormalOnly => Self::NormalOnly,
            EraseFilter::MultiplyOnly => Self::MultiplyOnly,
        }
    }
}

#[derive(uniffi::Record)]
pub struct InkPen {
    pub color: u32,
    pub width: f32,
    pub thinning: f32,
    pub multiply: bool,
}
#[derive(uniffi::Record)]
pub struct InkRange {
    pub start: f64,
    pub end: f64,
}
fn ranges(input: Vec<shared_core::InkRange>) -> Vec<InkRange> {
    input
        .into_iter()
        .map(|r| InkRange {
            start: r.start,
            end: r.end,
        })
        .collect()
}

#[derive(uniffi::Record)]
pub struct InkWindow {
    pub left: f32,
    pub top: f32,
    pub right: f32,
    pub bottom: f32,
}

#[derive(uniffi::Record)]
pub struct SelectedStroke {
    pub object_id: String,
    pub spans: Vec<InkRange>,
    pub indices: Vec<u32>,
    pub whole: bool,
}

#[derive(uniffi::Record)]
pub struct LassoResult {
    pub items: Vec<SelectedStroke>,
    pub bounds: Option<InkWindow>,
}

impl From<shared_core::LassoSelection> for LassoResult {
    fn from(hit: shared_core::LassoSelection) -> Self {
        Self {
            items: hit
                .items
                .into_iter()
                .map(|item| SelectedStroke {
                    object_id: item.object_id.to_string(),
                    spans: ranges(item.spans),
                    indices: item.indices.into_iter().map(|i| i as u32).collect(),
                    whole: item.whole,
                })
                .collect(),
            bounds: hit.bounds.map(|[l, t, r, b]| InkWindow {
                left: l as f32,
                top: t as f32,
                right: r as f32,
                bottom: b as f32,
            }),
        }
    }
}

#[derive(uniffi::Record)]
pub struct InkUpdate {
    pub unit_id: String,
    pub object_id: String,
    pub visible: Vec<InkRange>,
    #[uniffi(default = None)]
    pub points_bin: Option<Vec<u8>>,
    #[uniffi(default = None)]
    pub pen: Option<InkPen>,
    #[uniffi(default = None)]
    pub after_id: Option<String>,
}

impl InkUpdate {
    fn from_stroke(unit_id: Uuid, s: shared_core::Stroke, after_id: Option<Uuid>) -> Self {
        Self {
            unit_id: unit_id.to_string(),
            object_id: s.object_id.to_string(),
            visible: ranges(s.visible_ranges()),
            points_bin: Some(s.page_points_bin()),
            pen: Some(InkPen {
                color: s.pen.color,
                width: s.pen.width(),
                thinning: s.pen.thinning(),
                multiply: s.pen.multiply,
            }),
            after_id: after_id.map(|u| u.to_string()),
        }
    }
}

#[derive(uniffi::Record)]
pub struct InkDelta {
    pub appended_id: Option<String>,
    pub updates: Vec<InkUpdate>,
    pub touched: u32,
    pub can_undo: bool,
    pub can_redo: bool,
    #[uniffi(default = None)]
    pub selection: Option<LassoResult>,
}

impl InkDelta {
    fn new(doc: &NoteDoc, changes: Vec<shared_core::InkUpdate>, touched: usize) -> Self {
        Self {
            appended_id: None,
            updates: changes
                .into_iter()
                .map(|c| InkUpdate {
                    unit_id: c.unit_id.to_string(),
                    object_id: c.object_id.to_string(),
                    visible: ranges(c.visible),
                    points_bin: None,
                    pen: None,
                    after_id: None,
                })
                .collect(),
            touched: touched as u32,
            can_undo: doc.can_undo(),
            can_redo: doc.can_redo(),
            selection: None,
        }
    }

    fn from_strokes(doc: &NoteDoc, strokes: Vec<(Uuid, shared_core::Stroke)>) -> Self {
        let count = strokes.len();
        Self {
            appended_id: None,
            updates: strokes
                .into_iter()
                .map(|(unit_id, s)| InkUpdate::from_stroke(unit_id, s, None))
                .collect(),
            touched: count as u32,
            can_undo: doc.can_undo(),
            can_redo: doc.can_redo(),
            selection: None,
        }
    }
}

#[derive(uniffi::Record)]
pub struct InkStroke {
    pub visible: Vec<InkRange>,
    pub object_id: String,
    pub points_bin: Vec<u8>,
    pub pen: InkPen,
    pub creation_undone: bool,
    pub erased_by: Vec<String>,
    pub partial_erases: HashMap<String, Vec<InkRange>>,
}
#[derive(uniffi::Record)]
pub struct Sheet {
    pub unit_id: String,
    pub paper: Paper,
    pub extra_rotation: i32,
    pub creation_undone: bool,
    pub hidden_by: Vec<String>,
    pub strokes: Vec<InkStroke>,
}
#[derive(uniffi::Record)]
pub struct DocumentView {
    pub doc_id: String,
    pub default_height: f64,
    pub pages: Vec<Sheet>,
}

impl From<shared_core::Page> for Sheet {
    fn from(p: shared_core::Page) -> Self {
        let paper = match p.kind {
            PageKind::Canvas(c) => Paper::Blank { height: c.height() },
            PageKind::Pdf(s) => Paper::Pdf {
                hash: s.hash().into(),
                page_index: s.page_index,
                view_box: s.view_box().to_vec(),
                user_unit: s.user_unit(),
                rotation: s.rotation as i32,
            },
        };
        Self {
            unit_id: p.unit_id.to_string(),
            paper,
            extra_rotation: p.extra_rotation as i32,
            creation_undone: p.creation_undone,
            hidden_by: p.hidden_by.into_iter().map(|v| v.to_string()).collect(),
            strokes: p
                .strokes
                .into_iter()
                .map(|s| InkStroke {
                    visible: ranges(s.visible_ranges()),
                    object_id: s.object_id.to_string(),
                    points_bin: s.page_points_bin(),
                    pen: InkPen {
                        color: s.pen.color,
                        width: s.pen.width(),
                        thinning: s.pen.thinning(),
                        multiply: s.pen.multiply,
                    },
                    creation_undone: s.creation_undone,
                    partial_erases: s
                        .partial_erases
                        .into_iter()
                        .map(|(key, spans)| (key.to_string(), ranges(spans)))
                        .collect(),
                    erased_by: s.erased_by.into_iter().map(|v| v.to_string()).collect(),
                })
                .collect(),
        }
    }
}

#[derive(uniffi::Object)]
pub struct NoteSession(Mutex<NoteDoc>);

impl NoteSession {
    fn wrap(doc: NoteDoc) -> Arc<Self> {
        Arc::new(Self(Mutex::new(doc)))
    }
    fn doc(&self) -> Result<MutexGuard<'_, NoteDoc>> {
        self.0.lock().map_err(|_| CoreError::Failure {
            reason: "session poisoned".into(),
        })
    }
}

#[uniffi::export]
impl NoteSession {
    #[uniffi::constructor]
    pub fn new() -> Result<Arc<Self>> {
        Ok(Self::wrap(NoteDoc::new()?))
    }

    #[uniffi::constructor]
    pub fn from_markdown(text: String) -> Result<Arc<Self>> {
        Ok(Self::wrap(NoteDoc::from_markdown(text)?))
    }

    #[uniffi::constructor]
    pub fn from_snapshot(snapshot: Vec<u8>) -> Result<Arc<Self>> {
        Ok(Self::wrap(NoteDoc::from_snapshot(&snapshot)?))
    }

    /// Only for a continuous local history held under an exclusive storage lock.
    #[uniffi::constructor]
    pub fn recover(
        snapshot: Option<Vec<u8>>,
        updates: Vec<Vec<u8>>,
        writer: Option<Writer>,
    ) -> Result<Arc<Self>> {
        let writer = match writer {
            Some(w) => Some(WriterState::new(id(&w.doc_id)?, w.peer_id, w.next_counter)?),
            None => None,
        };
        Ok(Self::wrap(NoteDoc::recover(
            snapshot.as_deref(),
            updates.iter().map(Vec::as_slice),
            writer,
        )?))
    }

    pub fn duplicate(&self) -> Result<Arc<Self>> {
        Ok(Self::wrap(self.doc()?.duplicate()?))
    }

    pub fn writer_state(&self) -> Result<Writer> {
        Ok(self.doc()?.writer_state().into())
    }

    pub fn snapshot(&self) -> Result<Vec<u8>> {
        Ok(self.doc()?.snapshot()?)
    }

    pub fn asset_revision(&self) -> Result<u64> {
        Ok(self.doc()?.asset_revision())
    }
    pub fn asset_references(&self) -> Result<HashMap<String, bool>> {
        Ok(self
            .doc()?
            .replica()
            .assets()
            .iter()
            .map(|(key, usage)| (key.to_hex(), usage.required))
            .collect())
    }
    pub fn referenced_assets(&self) -> Result<Vec<String>> {
        Ok(self
            .doc()?
            .replica()
            .assets()
            .keys()
            .map(|key| key.to_hex())
            .collect())
    }
    pub fn reading_order(&self) -> Result<String> {
        serde_json::to_string(&self.doc()?.reading_order()?)
            .map_err(|_| Error::Invalid("reading order").into())
    }
    pub fn markdown(&self) -> Result<String> {
        serde_json::to_string(&self.doc()?.replica().markdown()?)
            .map_err(|_| Error::Invalid("section projection").into())
    }
    pub fn edit_markdown(&self, version: Vec<u8>, edit: String) -> Result<Option<String>> {
        let vv = decode_version(&version)?;
        let action = serde_json::from_str(&edit).map_err(|_| Error::Invalid("section edit"))?;
        self.doc()?
            .edit_markdown_with_patch(&WireVersion::from_vv(&vv)?, action)?
            .map(|patch| {
                serde_json::to_string(&patch).map_err(|_| Error::Invalid("section patch").into())
            })
            .transpose()
    }
    pub fn version(&self) -> Result<Vec<u8>> {
        Ok(self.doc()?.version().encode())
    }

    pub fn updates_since(&self, version: Option<Vec<u8>>) -> Result<Vec<u8>> {
        let base = match version {
            None => VersionVector::new(),
            Some(bytes) => decode_version(&bytes)?,
        };
        Ok(self.doc()?.updates_since(&base)?)
    }

    pub fn merge_remote(
        &self,
        update: Vec<u8>,
        pdf: Option<String>,
        checkpoint: bool,
        commit: Box<dyn RemoteCommit>,
    ) -> Result<()> {
        self.doc()?.merge_with_checkpoint(
            &update,
            checkpoint,
            |view, version, writer, snapshot, assets| {
                for page in &view.pages {
                    if let PageKind::Pdf(source) = &page.kind
                        && pdf.as_deref() != Some(source.hash())
                    {
                        return Err(Error::Invalid("PDF reference").into());
                    }
                }
                if !commit.save(
                    version.encode(),
                    writer.into(),
                    view.visible_pages().count() as u32,
                    snapshot,
                    assets
                        .iter()
                        .map(|(key, usage)| (key.to_hex(), usage.required))
                        .collect(),
                ) {
                    return Err(CoreError::Failure {
                        reason: "remote commit failed".into(),
                    });
                }
                Ok(())
            },
        )
    }

    /// Import without a backing store.
    pub fn merge(&self, update: Vec<u8>) -> Result<()> {
        Ok(self.doc()?.merge(&update)?)
    }

    pub fn view(&self) -> Result<DocumentView> {
        let v = self.doc()?.view()?;
        Ok(DocumentView {
            doc_id: v.doc_id.to_string(),
            default_height: v.default_canvas.height(),
            pages: v.pages.into_iter().map(Sheet::from).collect(),
        })
    }

    /// Page layout only, for clients that already hold the ink projection.
    pub fn page_layout(&self) -> Result<Vec<Sheet>> {
        Ok(self
            .doc()?
            .page_layout()?
            .pages
            .into_iter()
            .map(Sheet::from)
            .collect())
    }

    pub fn chapter_pages(&self, section: String, with_ink: bool) -> Result<Vec<Sheet>> {
        Ok(self
            .doc()?
            .chapter_pages(id(&section)?, with_ink)?
            .into_iter()
            .map(Sheet::from)
            .collect())
    }
    pub fn insert_markdown_page(&self, after: Option<String>) -> Result<String> {
        let section = self
            .doc()?
            .insert_markdown_page(after.as_deref().map(id).transpose()?)?;
        serde_json::to_string(&section).map_err(|_| Error::Invalid("Markdown projection").into())
    }
    pub fn insert_blank_page(&self, after: Option<String>) -> Result<String> {
        Ok(self
            .doc()?
            .insert_page(
                PageKind::Canvas(Canvas::A4),
                after.as_deref().map(id).transpose()?,
            )?
            .to_string())
    }
    pub fn add_blank_page(&self) -> Result<String> {
        Ok(self
            .doc()?
            .add_page(PageKind::Canvas(Canvas::A4))?
            .to_string())
    }

    pub fn add_page(&self, paper: Paper) -> Result<String> {
        Ok(self.doc()?.add_page(paper.try_into()?)?.to_string())
    }

    pub fn move_unit(&self, page: String, position: u32) -> Result<()> {
        Ok(self.doc()?.move_unit(id(&page)?, position as usize)?)
    }

    pub fn set_rotation(&self, page: String, degrees: i32) -> Result<()> {
        Ok(self
            .doc()?
            .set_rotation(id(&page)?, Rotation::try_from(i64::from(degrees))?)?)
    }

    pub fn delete_page(&self, page: String) -> Result<String> {
        Ok(self.doc()?.delete_page(id(&page)?)?.to_string())
    }

    pub fn undo_delete(&self, page: String, deletion: String) -> Result<()> {
        Ok(self.doc()?.undo_delete(id(&page)?, id(&deletion)?)?)
    }

    pub fn restore_page(&self, page: String) -> Result<()> {
        Ok(self.doc()?.restore_page(id(&page)?)?)
    }

    pub fn add_stroke(&self, page: String, points_bin: Vec<u8>, pen: InkPen) -> Result<String> {
        let mut doc = self.doc()?;
        append(&mut doc, page, points_bin, pen)
    }

    /// One crossing per completed pen gesture. Return the canonical ID and
    /// history flags without copying the points back out of the document.
    pub fn append_ink(&self, page: String, points_bin: Vec<u8>, pen: InkPen) -> Result<InkDelta> {
        let mut doc = self.doc()?;
        let appended_id = Some(append(&mut doc, page, points_bin, pen)?);
        Ok(InkDelta {
            appended_id,
            ..InkDelta::new(&doc, vec![], 1)
        })
    }

    #[allow(clippy::too_many_arguments)]
    pub fn erase_batch(
        &self,
        page: String,
        partial: bool,
        radius: f64,
        window: InkWindow,
        samples: Vec<u8>,
        finish: bool,
        filter: EraseFilter,
    ) -> Result<InkDelta> {
        let mut doc = self.doc()?;
        let mode = shared_core::Eraser {
            partial,
            filter: filter.into(),
        };
        let (changes, count) = doc.erase_batch(
            id(&page)?,
            mode,
            radius,
            Some([window.left, window.top, window.right, window.bottom].map(f64::from)),
            &Points::from_bytes(samples)?,
            finish,
        )?;
        Ok(InkDelta::new(&doc, changes, count))
    }

    pub fn cancel_erase(&self) -> Result<InkDelta> {
        let mut doc = self.doc()?;
        let changes = doc.cancel_erase();
        Ok(InkDelta::new(&doc, changes, 0))
    }

    pub fn clear_overflow(&self, page: String) -> Result<InkDelta> {
        let mut doc = self.doc()?;
        let changes = doc.clear_overflow(id(&page)?)?;
        let count = changes.len();
        Ok(InkDelta::new(&doc, changes, count))
    }

    pub fn ink_history(&self, redo: bool) -> Result<InkDelta> {
        let mut doc = self.doc()?;
        let strokes = doc.stroke_history(redo)?;
        Ok(InkDelta::from_strokes(&doc, strokes))
    }

    pub fn lasso_select(&self, page: String, polygon: Vec<f64>) -> Result<LassoResult> {
        if !polygon.len().is_multiple_of(2) {
            return Err(Error::Invalid("lasso polygon").into());
        }
        let pts: Vec<[f64; 2]> = polygon.chunks_exact(2).map(|c| [c[0], c[1]]).collect();
        let hit = self.doc()?.lasso_select(id(&page)?, &pts)?;
        Ok(hit.into())
    }

    pub fn translate_strokes(
        &self,
        page: String,
        items: Vec<SelectedStroke>,
        dx: f64,
        dy: f64,
    ) -> Result<InkDelta> {
        let page_id = id(&page)?;
        let selected: Vec<shared_core::SelectedStroke> = items
            .into_iter()
            .map(|item| {
                Ok(shared_core::SelectedStroke {
                    object_id: id(&item.object_id)?,
                    spans: item
                        .spans
                        .into_iter()
                        .map(|r| shared_core::InkRange {
                            start: r.start,
                            end: r.end,
                        })
                        .collect(),
                    indices: item.indices.into_iter().map(|i| i as usize).collect(),
                    whole: item.whole,
                })
            })
            .collect::<Result<Vec<_>>>()?;
        let mut doc = self.doc()?;
        let res = doc.translate_strokes(page_id, &selected, dx, dy)?;
        let count = res.strokes.len() as u32;
        Ok(InkDelta {
            appended_id: None,
            updates: res
                .strokes
                .into_iter()
                .map(|entry| InkUpdate::from_stroke(page_id, entry.stroke, entry.after_id))
                .collect(),
            touched: count,
            can_undo: doc.can_undo(),
            can_redo: doc.can_redo(),
            selection: Some(res.selection.into()),
        })
    }

    pub fn erase_strokes(&self, page: String, objects: Vec<String>) -> Result<String> {
        let ids = objects.iter().map(|s| id(s)).collect::<Result<Vec<_>>>()?;
        Ok(self.doc()?.erase_strokes(id(&page)?, &ids)?.to_string())
    }

    pub fn erase_ranges(
        &self,
        page: String,
        hits: HashMap<String, Vec<InkRange>>,
    ) -> Result<String> {
        let mut targets = BTreeMap::new();
        for (key, ranges) in hits {
            let spans = ranges
                .into_iter()
                .map(|r| shared_core::InkRange {
                    start: r.start,
                    end: r.end,
                })
                .collect();
            targets.insert(id(&key)?, spans);
        }
        Ok(self.doc()?.erase_ranges(id(&page)?, targets)?.to_string())
    }

    pub fn can_undo(&self) -> Result<bool> {
        Ok(self.doc()?.can_undo())
    }
    pub fn can_redo(&self) -> Result<bool> {
        Ok(self.doc()?.can_redo())
    }
    pub fn undo(&self) -> Result<bool> {
        Ok(self.doc()?.undo()?)
    }
    pub fn redo(&self) -> Result<bool> {
        Ok(self.doc()?.redo()?)
    }
    pub fn clear_history(&self) -> Result<()> {
        self.doc()?.clear_history();
        Ok(())
    }

    pub fn undo_erase(&self, page: String, gesture: String) -> Result<()> {
        Ok(self.doc()?.undo_erase(id(&page)?, id(&gesture)?)?)
    }
}

fn append(doc: &mut NoteDoc, page: String, points_bin: Vec<u8>, pen: InkPen) -> Result<String> {
    let points = Points::from_bytes(points_bin)?;
    let mut style = Pen::new(pen.color, pen.width, pen.thinning)?;
    style.multiply = pen.multiply;
    Ok(doc.add_stroke(id(&page)?, points, style)?.to_string())
}

#[derive(uniffi::Record)]
pub struct DirectoryEntry {
    pub parent: Option<String>,
    pub folder: bool,
    pub doc_id: String,
    pub name: String,
    pub trashed: bool,
}

#[derive(uniffi::Record)]
pub struct DirectoryCheckpoint {
    pub snapshot: Vec<u8>,
    pub version: Vec<u8>,
    pub peer_id: Option<u64>,
    pub next_counter: i32,
}

#[uniffi::export]
pub fn valid_note_title(name: String) -> bool {
    shared_core::WorkspaceDoc::parse_title(&name).is_ok()
}

#[derive(uniffi::Object)]
pub struct WorkspaceSession(Mutex<shared_core::WorkspaceDoc>);

impl WorkspaceSession {
    fn doc(&self) -> Result<MutexGuard<'_, shared_core::WorkspaceDoc>> {
        self.0.lock().map_err(|_| CoreError::Failure {
            reason: "workspace poisoned".into(),
        })
    }
}

#[uniffi::export]
impl WorkspaceSession {
    #[uniffi::constructor]
    pub fn new() -> Result<Arc<Self>> {
        Ok(Arc::new(Self(
            Mutex::new(shared_core::WorkspaceDoc::new()?),
        )))
    }

    #[uniffi::constructor]
    pub fn from_snapshot(snapshot: Vec<u8>, local: Option<Arc<Self>>) -> Result<Arc<Self>> {
        let mut doc = shared_core::WorkspaceDoc::from_snapshot(&snapshot)?;
        if let Some(local) = local {
            doc.adopt_local(&*local.doc()?)?;
        }
        Ok(Arc::new(Self(Mutex::new(doc))))
    }

    pub fn merge_remote(&self, update: Vec<u8>) -> Result<bool> {
        Ok(self.doc()?.merge_remote(&update)?)
    }

    pub fn updates_since(&self, version: Vec<u8>) -> Result<Vec<u8>> {
        let vv =
            VersionVector::decode(&version).map_err(|_| Error::Invalid("workspace version"))?;
        Ok(self.doc()?.updates_since(&vv)?)
    }

    #[uniffi::constructor]
    pub fn recover(checkpoint: DirectoryCheckpoint) -> Result<Arc<Self>> {
        let doc = shared_core::WorkspaceDoc::recover_checkpoint(
            &checkpoint.snapshot,
            &checkpoint.version,
            checkpoint.peer_id,
            checkpoint.next_counter,
        )?;
        Ok(Arc::new(Self(Mutex::new(doc))))
    }

    pub fn checkpoint(&self) -> Result<DirectoryCheckpoint> {
        let doc = self.doc()?;
        let (peer_id, next_counter) = doc.writer();
        Ok(DirectoryCheckpoint {
            snapshot: doc.snapshot()?,
            version: doc.version().encode(),
            peer_id: (next_counter != 0).then_some(peer_id),
            next_counter,
        })
    }

    pub fn entries(&self) -> Result<Vec<DirectoryEntry>> {
        Ok(self.doc()?.entries().iter().map(directory_entry).collect())
    }

    pub fn entry(&self, doc_id: String) -> Result<Option<DirectoryEntry>> {
        Ok(self.doc()?.entry(id(&doc_id)?).map(directory_entry))
    }

    pub fn add_note(
        &self,
        doc_id: String,
        name: String,
        parent: Option<String>,
    ) -> Result<DirectoryEntry> {
        Ok(directory_entry(self.doc()?.add_note(
            id(&doc_id)?,
            &name,
            parent.as_deref().map(id).transpose()?,
        )?))
    }
    pub fn create_folder(&self, parent: Option<String>, name: String) -> Result<String> {
        Ok(self
            .doc()?
            .create_folder(parent.as_deref().map(id).transpose()?, &name)?
            .to_string())
    }
    pub fn move_entry(&self, entry: String, parent: Option<String>) -> Result<()> {
        Ok(self
            .doc()?
            .move_entry(id(&entry)?, parent.as_deref().map(id).transpose()?)?)
    }
    pub fn rename(&self, doc_id: String, name: String) -> Result<()> {
        Ok(self.doc()?.rename(id(&doc_id)?, &name)?)
    }
    pub fn set_trashed(&self, doc_id: String, trashed: bool) -> Result<()> {
        Ok(self.doc()?.set_trashed(id(&doc_id)?, trashed)?)
    }
}

fn directory_entry(entry: &shared_core::WorkspaceTreeEntry) -> DirectoryEntry {
    DirectoryEntry {
        doc_id: entry.id.to_string(),
        parent: entry.parent_id.map(|id| id.to_string()),
        folder: entry.kind == shared_core::WorkspaceEntryKind::Folder,
        name: entry.name.clone(),
        trashed: entry.in_trash,
    }
}

fn decode_version(bytes: &[u8]) -> Result<VersionVector> {
    VersionVector::decode(bytes).map_err(|_| Error::Invalid("version vector").into())
}

/// Convert Loro binary version vector bytes into canonical `/api/v1` JSON (`{"21":"10"}`).
#[uniffi::export]
pub fn encode_version_json(version: Vec<u8>) -> Result<String> {
    let vv = decode_version(&version)?;
    Ok(WireVersion::from_vv(&vv)?.to_json_string()?)
}

/// Parse canonical `/api/v1` JSON version vector into Loro binary version vector bytes.
#[uniffi::export]
pub fn decode_version_json(json: String) -> Result<Vec<u8>> {
    Ok(WireVersion::from_json_str(&json)?.to_vv().encode())
}

/// Partial order check `left <= right` on Loro binary version vectors.
#[uniffi::export]
pub fn version_at_most(left: Vec<u8>, right: Vec<u8>) -> Result<bool> {
    Ok(version_leq(
        &decode_version(&left)?,
        &decode_version(&right)?,
    ))
}

/// Loro encodes a map. Peer order may change between import and recovery.
#[uniffi::export]
pub fn versions_equal(left: Vec<u8>, right: Vec<u8>) -> Result<bool> {
    Ok(version_eq(
        &decode_version(&left)?,
        &decode_version(&right)?,
    ))
}

/// PDFium exposes page boxes and rotation but not /UserUnit. Read the page tree
/// once for the same private file descriptor as the renderer, without a JVM copy.
#[uniffi::export]
pub fn pdf_units(path: String) -> Result<Vec<f64>> {
    let io = |_: std::io::Error| CoreError::Failure {
        reason: "PDF unavailable".into(),
    };
    let file = std::fs::File::open(path).map_err(io)?;
    if !(1..=shared_core::MAX_PDF_BYTES).contains(&file.metadata().map_err(io)?.len()) {
        return Err(Error::Invalid("PDF length").into());
    }
    // SAFETY: Android passes its private, closed-for-writing original. Repairs
    // replace the directory entry atomically and never mutate an open inode.
    let data = Arc::new(unsafe { memmap2::Mmap::map(&file) }.map_err(io)?);
    let pages = shared_core::inspect_pdf_data(shared_core::AssetHash::from_bytes([0; 32]), data)?;
    Ok(pages.iter().map(PdfSource::user_unit).collect())
}

#[uniffi::export]
pub fn asset_media(prefix: Vec<u8>, size: u64) -> Result<String> {
    Ok(shared_core::transfer::original_media(&prefix, size)?.to_string())
}

#[uniffi::export]
pub fn upload_plan(
    body: String,
    hash: String,
    size: u64,
    media: String,
    resuming: bool,
) -> Result<String> {
    Ok(shared_core::transfer::UploadPlan::json(
        &body, &hash, size, &media, resuming,
    )?)
}

#[uniffi::export]
pub fn image_source(data: Vec<u8>) -> Result<String> {
    let source = shared_core::markdown::ImageSource::inspect(&data)?;
    serde_json::to_string(&source).map_err(|_| Error::Invalid("image source").into())
}
