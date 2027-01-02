//! One local NoteDoc session for both hosts. Only the host owns I/O and the write lock.
mod directory;
pub use directory::*;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use shared_core::{
    Canvas, Eraser, InkPoint, InkUpdate, NoteDoc, Page, PageKind, PdfSource, Pen, Points, Rotation,
    Stroke, Uuid, WriterState, parse_id,
};
pub use shared_core::{
    ContentDigest, MediaType, NoteAssets, WorkspaceEntryKind,
    transfer::{UploadPlan, original_media},
};
use std::collections::HashMap;
use std::error::Error;

type Result<T> = std::result::Result<T, Box<dyn Error>>;

pub use shared_core::{AssetHash, MAX_IMAGE_BYTES, markdown::ImageSource};
pub fn hash(data: &[u8]) -> String {
    format!("{:x}", Sha256::digest(data))
}

#[derive(Serialize, Deserialize, Clone, Debug)]
pub struct Entry {
    pub id: String,
    pub asset: Option<String>,
    pub position: u32,
    pub modified: f64,
    pub pages: usize,
    // JS numbers cannot represent all PeerIDs.
    peer: String,
    next: i32,
    version: Vec<u8>,
}
impl Entry {
    fn advance(&mut self, now: f64, writer: WriterState, version: &shared_core::VersionVector) {
        self.position += 1;
        self.modified = now;
        self.peer = writer.peer_id().to_string();
        self.next = writer.next_counter();
        self.version = version.encode();
    }
    pub fn wire_version(&self) -> Result<String> {
        let version = shared_core::VersionVector::decode(&self.version)?;
        Ok(shared_core::WireVersion::from_vv(&version)?.to_json_string()?)
    }
}
#[derive(Deserialize, Serialize)]
struct Source {
    bounds: [f64; 4],
    unit: f64,
    rotation: i64,
}
#[derive(Deserialize)]
struct Seed {
    parent: Option<String>,
    title: String,
    pages: Vec<Source>,
    #[serde(rename = "blankPages", default)]
    blank_pages: Option<usize>,
    markdown: Option<String>,
}
#[derive(Deserialize)]
#[serde(tag = "type", rename_all = "camelCase")]
enum Action {
    ClearOverflow {
        page: String,
    },
    Markdown {
        version: Vec<u8>,
        edit: shared_core::markdown::Edit,
    },
    Add {
        after: Option<Uuid>,
    },
    AddMarkdown {
        after: Option<Uuid>,
    },
    Undo,
    Redo,
    Rotate {
        page: String,
        rotation: i64,
    },
    Move {
        page: String,
        to: usize,
    },
    DeletePage {
        page: String,
    },
    RestorePage {
        page: String,
    },
    Pen {
        page: String,
        samples: Vec<[f32; 3]>,
        width: f32,
        color: u32,
        thinning: f32,
        multiply: bool,
    },
    Erase(EraseBatch),
    Translate {
        page: String,
        items: Vec<SelectedItem>,
        dx: f64,
        dy: f64,
    },
}
#[derive(Deserialize)]
struct LassoQuery {
    page: String,
    polygon: Vec<[f64; 2]>,
}
#[derive(Serialize, Deserialize)]
struct SelectedRange {
    start: f64,
    end: f64,
}
#[derive(Serialize, Deserialize)]
struct SelectedItem {
    id: String,
    spans: Vec<SelectedRange>,
    #[serde(default)]
    indices: Vec<usize>,
    whole: bool,
}
#[derive(Serialize)]
struct LassoHit {
    items: Vec<SelectedItem>,
    bounds: Option<[f64; 4]>,
}
impl From<shared_core::LassoSelection> for LassoHit {
    fn from(hit: shared_core::LassoSelection) -> Self {
        Self {
            items: hit
                .items
                .into_iter()
                .map(|item| SelectedItem {
                    id: item.object_id.to_string(),
                    spans: item
                        .spans
                        .into_iter()
                        .map(|r| SelectedRange {
                            start: r.start,
                            end: r.end,
                        })
                        .collect(),
                    indices: item.indices,
                    whole: item.whole,
                })
                .collect(),
            bounds: hit.bounds,
        }
    }
}
#[derive(Clone, Copy, Deserialize)]
#[serde(rename_all = "camelCase")]
enum EraseFilter {
    All,
    Normal,
    Multiply,
}
impl From<EraseFilter> for shared_core::EraseFilter {
    fn from(filter: EraseFilter) -> Self {
        match filter {
            EraseFilter::All => Self::All,
            EraseFilter::Normal => Self::NormalOnly,
            EraseFilter::Multiply => Self::MultiplyOnly,
        }
    }
}
#[derive(Deserialize)]
struct EraseBatch {
    page: String,
    samples: Vec<[f32; 3]>,
    partial: bool,
    filter: EraseFilter,
    radius: f64,
    #[serde(default)]
    window: Option<[f64; 4]>,
}
#[derive(Serialize)]
struct InkDelta {
    page: String,
    id: String,
    paths: Vec<Vec<[f64; 3]>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    color: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    multiply: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    after: Option<String>,
}
fn points(raw: Vec<[f32; 3]>) -> shared_core::Result<Points> {
    Points::new(
        &raw.into_iter()
            .map(|[u, v, pressure]| InkPoint { u, v, pressure })
            .collect::<Vec<_>>(),
    )
}
#[derive(Default)]
struct ErasePreview {
    strokes: HashMap<Uuid, Stroke>,
    // Only keep intervals until commit. A later batch supersedes the previous hit.
    hits: HashMap<Uuid, InkUpdate>,
}
impl ErasePreview {
    fn project(&self, update: &InkUpdate) -> InkDelta {
        InkDelta {
            page: update.unit_id.to_string(),
            id: update.object_id.to_string(),
            paths: self.strokes[&update.object_id]
                .paths_for(update.visible.iter().copied())
                .collect(),
            color: None,
            multiply: None,
            after: None,
        }
    }
}
#[derive(Serialize)]
struct Ink {
    id: String,
    multiply: bool,
    color: u32,
    paths: Vec<Vec<[f64; 3]>>,
}
impl From<&Stroke> for Ink {
    fn from(s: &Stroke) -> Self {
        Self {
            id: s.object_id.to_string(),
            color: s.pen.color,
            multiply: s.pen.multiply,
            paths: s.visible_paths().collect(),
        }
    }
}
#[derive(Serialize)]
struct Sheet {
    id: String,
    height: f64,
    pdf: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    source: Option<Source>,
    rotation: u16,
    // Absent on a layout edit when the client already has this page's ink.
    #[serde(skip_serializing_if = "Option::is_none")]
    ink: Option<Vec<Ink>>,
}
fn pdf_index(page: &Page) -> Option<u32> {
    match &page.kind {
        PageKind::Pdf(src) => Some(src.page_index),
        _ => None,
    }
}
fn ink(page: &Page, history: bool) -> Vec<Ink> {
    page.strokes
        .iter()
        .filter(|s| history || s.is_visible())
        .map(Ink::from)
        .collect()
}
impl Sheet {
    fn new(page: &Page, ink: Option<Vec<Ink>>) -> Self {
        Self {
            id: page.unit_id.to_string(),
            height: page.kind.height(),
            rotation: page.extra_rotation as u16,
            pdf: pdf_index(page),
            source: match &page.kind {
                PageKind::Pdf(src) => Some(Source {
                    bounds: src.view_box(),
                    unit: src.user_unit(),
                    rotation: src.rotation as i64,
                }),
                _ => None,
            },
            ink,
        }
    }
}
#[derive(Serialize)]
struct Chapter {
    #[serde(flatten)]
    section: shared_core::markdown::Section,
    sheets: Vec<Sheet>,
}
#[derive(Serialize)]
struct DeletedSheet {
    #[serde(flatten)]
    sheet: Sheet,
    strokes: usize,
}
impl DeletedSheet {
    fn new(page: &Page, strokes: usize) -> Self {
        Self {
            sheet: Sheet::new(page, None),
            strokes,
        }
    }
}
#[derive(Serialize)]
#[serde(untagged)]
enum Change {
    Source {
        patch: shared_core::markdown::Patch,
    },
    Markdown {
        sections: Vec<Chapter>,
    },
    Append {
        page: String,
        appended: Ink,
    },
    Ink {
        changed: Vec<InkDelta>,
        #[serde(skip_serializing_if = "Option::is_none")]
        selection: Option<LassoHit>,
    },
    AddChapter {
        chapter: Box<Chapter>,
    },
    Add {
        added: Sheet,
    },
    Full {
        #[serde(skip_serializing_if = "Option::is_none")]
        sections: Option<Vec<Chapter>>,
        pages: Vec<Sheet>,
        deleted: Vec<DeletedSheet>,
    },
}
#[derive(Serialize)]
struct View<'a> {
    #[serde(skip_serializing_if = "Option::is_none")]
    order: Option<Vec<shared_core::layout::ReadingUnit>>,
    entry: &'a Entry,
    #[serde(flatten)]
    change: Change,
    undo: bool,
    redo: bool,
}

#[cfg_attr(target_arch = "wasm32", wasm_bindgen::prelude::wasm_bindgen)]
pub struct Session {
    doc: NoteDoc,
    entry: Entry,
    pending: Vec<u8>,
    title: String,
    parent: Option<String>,
    // Pages whose ink must be sent again on restore. Only soft deletes have a count.
    hidden: HashMap<Uuid, Option<usize>>,
    change: Option<Change>,
    preview: Option<ErasePreview>,
}

impl Session {
    pub fn create(seed: &str, now: f64, asset: Option<String>) -> Result<Self> {
        let Seed {
            parent,
            title,
            pages,
            blank_pages,
            markdown,
        } = serde_json::from_str(seed)?;
        let title = shared_core::WorkspaceDoc::parse_title(&title)?.to_owned();
        if pages.len() > 2000 || asset.is_some() == pages.is_empty() {
            return Err("invalid note".into());
        }
        let doc = if let Some(text) = markdown {
            if asset.is_some() || blank_pages.is_some() {
                return Err("ambiguous note type".into());
            }
            NoteDoc::from_markdown(text)?
        } else {
            let mut doc = NoteDoc::new()?;
            if let Some(hash) = &asset {
                for (index, p) in pages.into_iter().enumerate() {
                    let src = PdfSource::new(
                        hash,
                        index as u32,
                        p.bounds,
                        p.unit,
                        Rotation::try_from(p.rotation)?,
                    )?;
                    doc.add_page(PageKind::Pdf(src))?;
                }
            } else {
                let count = blank_pages.unwrap_or(1);
                if !(1..=100).contains(&count) {
                    return Err("blank pages must be between 1 and 100".into());
                }
                for _ in 0..count {
                    doc.add_page(PageKind::Canvas(Canvas::A4))?;
                }
            }
            doc
        };
        Self::initial(doc, title, parent, now)
    }
    pub fn download(id: &str, data: &[u8], now: f64) -> Result<Self> {
        let doc = NoteDoc::from_snapshot(data)?;
        if doc.id() != parse_id(id)? {
            return Err("wrong note".into());
        }
        Self::initial(doc, String::new(), None, now)
    }
    pub fn duplicate(&self, title: &str, now: f64) -> Result<Self> {
        Self::initial(self.doc.duplicate()?, title.into(), None, now)
    }
    pub fn updates(&self, version: &str) -> Result<Vec<u8>> {
        let base = shared_core::WireVersion::from_json_str(version)?.to_vv();
        if shared_core::version_leq(&self.doc.version(), &base) {
            return Ok(vec![]);
        }
        Ok(self.doc.updates_since(&base)?)
    }
    // The candidate view already includes ink and visibility. Derive the
    // host header and redo cache from it before committing the log record.
    pub fn merge_with(
        &mut self,
        update: &[u8],
        now: f64,
        persist: impl FnOnce(&Entry, &shared_core::NoteAssets) -> Result<()>,
    ) -> Result<bool> {
        let mut entry = self.entry.clone();
        let mut hidden = None;
        self.doc.merge_with_checkpoint(
            update,
            false,
            |view, version, writer, _, assets| -> Result<()> {
                hidden = Some(Self::hidden(view, &entry)?);
                entry.pages = view.visible_pages().count();
                entry.advance(now, writer, version);
                persist(&entry, assets)
            },
        )?;
        let Some(hidden) = hidden else {
            return Ok(false);
        };
        self.change = None;
        self.hidden = hidden;
        self.pending.clear();
        self.entry = entry;
        Ok(true)
    }
    fn initial(mut doc: NoteDoc, title: String, parent: Option<String>, now: f64) -> Result<Self> {
        let layout = doc.page_layout()?;
        let mut asset: Option<String> = None;
        for page in &layout.pages {
            if let PageKind::Pdf(source) = &page.kind {
                if asset.as_ref().is_some_and(|key| key != source.hash()) {
                    return Err("multiple PDFs".into());
                }
                asset = Some(source.hash().to_owned());
            }
        }
        doc.clear_history();
        let pending = doc.snapshot()?;
        let writer = doc.writer_state();
        let entry = Entry {
            id: doc.id().to_string(),
            asset,
            position: 0,
            modified: now,
            pages: layout.visible_pages().count(),
            peer: writer.peer_id().to_string(),
            next: writer.next_counter(),
            version: doc.version().encode(),
        };
        Ok(Self {
            doc,
            entry,
            pending,
            parent,
            title,
            hidden: HashMap::new(),
            change: None,
            preview: None,
        })
    }
    pub fn recover(entry: Entry, records: Vec<Vec<u8>>) -> Result<Self> {
        if records.len() != entry.position as usize + 1 {
            return Err("incomplete log".into());
        }
        let writer = WriterState::new(parse_id(&entry.id)?, entry.peer.parse()?, entry.next)?;
        let doc = NoteDoc::recover(
            Some(&records[0]),
            records[1..].iter().map(Vec::as_slice),
            Some(writer),
        )?;
        if doc.version() != shared_core::VersionVector::decode(&entry.version)? {
            return Err("version mismatch".into());
        }
        let hidden = Self::hidden(&doc.view()?, &entry)?;
        Ok(Self {
            doc,
            entry,
            pending: vec![],
            parent: None,
            title: String::new(),
            hidden,
            change: None,
            preview: None,
        })
    }
    fn hidden(view: &shared_core::NoteView, entry: &Entry) -> Result<HashMap<Uuid, Option<usize>>> {
        let mut hidden = HashMap::new();
        for page in &view.pages {
            if page.creation_undone {
                hidden.insert(page.unit_id, None);
            } else if !page.hidden_by.is_empty() {
                hidden.insert(page.unit_id, Some(page.visible_strokes().count()));
            }
            if let PageKind::Pdf(src) = &page.kind
                && entry.asset.as_deref() != Some(src.hash())
            {
                return Err("wrong PDF".into());
            }
        }
        Ok(hidden)
    }
    fn erase(&mut self, batch: EraseBatch, finish: bool) -> Result<Vec<InkDelta>> {
        let page = parse_id(&batch.page)?;
        let mode = Eraser {
            partial: batch.partial,
            filter: batch.filter.into(),
        };
        let samples = points(batch.samples)?;
        if self.preview.is_none() {
            let strokes = self.doc.begin_erase(page, mode, batch.radius)?;
            self.preview = Some(ErasePreview {
                strokes: strokes.into_iter().map(|s| (s.object_id, s)).collect(),
                ..Default::default()
            });
        }
        let (updates, _) =
            match self
                .doc
                .erase_batch(page, mode, batch.radius, batch.window, &samples, finish)
            {
                Ok(result) => result,
                Err(error) => {
                    self.cancel_erase()?;
                    return Err(error.into());
                }
            };
        let preview = self.preview.as_mut().unwrap();
        let mut deltas = Vec::new();
        for update in updates {
            if !finish {
                deltas.push(preview.project(&update));
            }
            preview.hits.insert(update.object_id, update);
        }
        if finish {
            let preview = self.preview.take().unwrap();
            deltas.extend(preview.hits.values().map(|u| preview.project(u)));
        }
        Ok(deltas)
    }
    pub fn erase_preview(&mut self, batch: &str) -> Result<String> {
        Ok(serde_json::to_string(
            &self.erase(serde_json::from_str(batch)?, false)?,
        )?)
    }
    pub fn cancel_erase(&mut self) -> Result<String> {
        let Some(preview) = self.preview.take() else {
            return Ok("[]".into());
        };
        let deltas: Vec<_> = self
            .doc
            .cancel_erase()
            .iter()
            .map(|u| preview.project(u))
            .collect();
        Ok(serde_json::to_string(&deltas)?)
    }
    pub fn lasso_select(&self, query: &str) -> Result<String> {
        let q: LassoQuery = serde_json::from_str(query)?;
        let hit = self.doc.lasso_select(parse_id(&q.page)?, &q.polygon)?;
        Ok(serde_json::to_string(&LassoHit::from(hit))?)
    }
    pub fn edit(&mut self, action: &str, now: f64) -> Result<bool> {
        let before = self.doc.version();
        self.change = Some(match serde_json::from_str(action)? {
            Action::ClearOverflow { page } => Change::Ink {
                changed: self
                    .doc
                    .clear_overflow(parse_id(&page)?)?
                    .into_iter()
                    .map(|hit| InkDelta {
                        page: page.clone(),
                        id: hit.object_id.to_string(),
                        paths: vec![],
                        color: None,
                        multiply: None,
                        after: None,
                    })
                    .collect(),
                selection: None,
            },
            Action::Markdown { version, edit } => {
                let vv = shared_core::VersionVector::decode(&version)?;
                match self
                    .doc
                    .edit_markdown_with_patch(&shared_core::WireVersion::from_vv(&vv)?, edit)?
                {
                    Some(patch) => Change::Source { patch },
                    None => Change::Markdown {
                        sections: self.chapters()?,
                    },
                }
            }
            Action::AddMarkdown { after } => Change::AddChapter {
                chapter: Box::new(Chapter {
                    section: self.doc.insert_markdown_page(after)?,
                    sheets: vec![],
                }),
            },
            Action::Add { after } => {
                let kind = PageKind::default();
                let height = kind.height();
                let id = self.doc.insert_page(kind, after)?;
                self.entry.pages += 1;
                Change::Add {
                    added: Sheet {
                        id: id.to_string(),
                        height,
                        pdf: None,
                        source: None,
                        rotation: 0,
                        ink: Some(vec![]),
                    },
                }
            }
            action @ (Action::Undo | Action::Redo) => {
                let strokes = self.doc.stroke_history(matches!(action, Action::Redo))?;
                if strokes.is_empty() && self.doc.version() != before {
                    self.page_change(true)?
                } else {
                    Change::Ink {
                        changed: strokes
                            .into_iter()
                            .map(|(page, stroke)| InkDelta {
                                page: page.to_string(),
                                id: stroke.object_id.to_string(),
                                paths: stroke.visible_paths().collect(),
                                color: Some(stroke.pen.color),
                                multiply: Some(stroke.pen.multiply),
                                after: None,
                            })
                            .collect(),
                        selection: None,
                    }
                }
            }
            Action::Rotate { page, rotation } => {
                self.doc
                    .set_rotation(parse_id(&page)?, Rotation::try_from(rotation)?)?;
                self.page_change(false)?
            }
            Action::Move { page, to } => {
                self.doc.move_unit(parse_id(&page)?, to)?;
                self.page_change(false)?
            }
            Action::DeletePage { page } => {
                self.doc.delete_page(parse_id(&page)?)?;
                self.page_change(false)?
            }
            Action::RestorePage { page } => {
                self.doc.restore_page(parse_id(&page)?)?;
                self.page_change(false)?
            }
            Action::Pen {
                page,
                samples,
                width,
                color,
                thinning,
                multiply,
            } => {
                let mut pen = Pen::new(color, width, thinning)?;
                pen.multiply = multiply;
                let points = points(samples)?;
                let object_id = self.doc.add_stroke(parse_id(&page)?, points.clone(), pen)?;
                Change::Append {
                    page,
                    appended: Ink::from(&Stroke::fresh(object_id, points, pen)),
                }
            }
            Action::Erase(batch) => Change::Ink {
                changed: self.erase(batch, true)?,
                selection: None,
            },
            Action::Translate {
                page,
                items,
                dx,
                dy,
            } => {
                let page_id = parse_id(&page)?;
                let selected: Vec<shared_core::SelectedStroke> = items
                    .into_iter()
                    .map(|item| {
                        Ok(shared_core::SelectedStroke {
                            object_id: parse_id(&item.id)?,
                            spans: item
                                .spans
                                .into_iter()
                                .map(|r| shared_core::InkRange {
                                    start: r.start,
                                    end: r.end,
                                })
                                .collect(),
                            indices: item.indices,
                            whole: item.whole,
                        })
                    })
                    .collect::<shared_core::Result<Vec<_>>>()?;
                let res = self.doc.translate_strokes(page_id, &selected, dx, dy)?;
                Change::Ink {
                    changed: res
                        .strokes
                        .into_iter()
                        .map(|entry| InkDelta {
                            page: page.clone(),
                            id: entry.stroke.object_id.to_string(),
                            paths: entry.stroke.visible_paths().collect(),
                            color: Some(entry.stroke.pen.color),
                            multiply: Some(entry.stroke.pen.multiply),
                            after: entry.after_id.map(|u| u.to_string()),
                        })
                        .collect(),
                    selection: Some(LassoHit::from(res.selection)),
                }
            }
        });
        if self.doc.version() == before {
            return Ok(false);
        }
        self.pending = self.doc.updates_since(&before)?;
        self.entry
            .advance(now, self.doc.writer_state(), &self.doc.version());
        Ok(true)
    }
    pub fn add_to(&self, data: &[u8], retry: bool) -> Result<Vec<u8>> {
        let add = serde_json::json!({"type":"add","id":self.entry.id,"title":self.title,"parent":self.parent});
        directory::update(data, &add.to_string(), retry)
    }
    pub fn asset_revision(&self) -> u64 {
        self.doc.asset_revision()
    }
    pub fn assets(&self) -> &NoteAssets {
        self.doc.replica().assets()
    }
    pub fn asset_keys(&self) -> Vec<String> {
        self.doc
            .replica()
            .assets()
            .keys()
            .map(|key| key.to_hex())
            .collect()
    }
    pub fn entry(&self) -> &Entry {
        &self.entry
    }
    pub fn bytes(&self) -> &[u8] {
        &self.pending
    }
    pub fn snapshot(&self) -> Result<Vec<u8>> {
        Ok(self.doc.snapshot()?)
    }
    pub fn mark_compacted(&mut self) {
        self.entry.position = 0;
        self.pending.clear();
    }
    pub fn edit_view(&mut self) -> Result<String> {
        match self.change.take() {
            Some(change) => self.serialize(change),
            None => self.view(),
        }
    }
    pub fn deleted_ink(&self, id: &str) -> Result<String> {
        let page = self.doc.deleted_cover(parse_id(id)?)?;
        Ok(serde_json::to_string(
            &page.visible_strokes().map(Ink::from).collect::<Vec<_>>(),
        )?)
    }
    fn chapters(&self) -> Result<Vec<Chapter>> {
        self.doc
            .replica()
            .markdown()?
            .into_iter()
            .map(|section| {
                let sheets = if section.layout.is_some() && !section.deleted {
                    self.doc
                        .chapter_pages(section.id, true)?
                        .iter()
                        .map(|p| Sheet::new(p, Some(ink(p, true))))
                        .collect()
                } else {
                    vec![]
                };
                Ok(Chapter { section, sheets })
            })
            .collect()
    }
    pub fn view(&self) -> Result<String> {
        let note = self.doc.view()?;
        let history = self.doc.can_undo() || self.doc.can_redo();
        let pages = note
            .visible_pages()
            .map(|p| Sheet::new(p, Some(ink(p, history))))
            .collect();
        let deleted = note
            .pages
            .iter()
            .filter(|p| !p.creation_undone && !p.hidden_by.is_empty())
            .map(|p| DeletedSheet::new(p, p.visible_strokes().count()))
            .collect();
        self.serialize(Change::Full {
            sections: Some(self.chapters()?),
            pages,
            deleted,
        })
    }
    fn page_change(&mut self, history: bool) -> Result<Change> {
        let note = self.doc.page_layout()?;
        let mut pages = Vec::new();
        let mut deleted = Vec::new();
        for p in &note.pages {
            let id = p.unit_id;
            if p.creation_undone {
                // Redoing creation must also restore the slots of any undone strokes.
                self.hidden.insert(id, None);
            } else if !p.hidden_by.is_empty() {
                let count = self.hidden.entry(id).or_default();
                let strokes = match *count {
                    Some(n) => n,
                    None => *count.insert(self.doc.page_view(id)?.visible_strokes().count()),
                };
                deleted.push(DeletedSheet::new(p, strokes));
            } else {
                let restored = if self.hidden.remove(&id).is_some() {
                    Some(ink(&self.doc.page_view(id)?, true))
                } else {
                    None
                };
                pages.push(Sheet::new(p, restored));
            }
        }
        self.entry.pages = pages.len();
        Ok(Change::Full {
            sections: history.then(|| self.chapters()).transpose()?,
            pages,
            deleted,
        })
    }
    fn serialize(&self, change: Change) -> Result<String> {
        Ok(serde_json::to_string(&View {
            order: matches!(
                change,
                Change::Full { .. }
                    | Change::Markdown { .. }
                    | Change::Add { .. }
                    | Change::AddChapter { .. }
            )
            .then(|| self.doc.reading_order())
            .transpose()?,
            entry: &self.entry,
            change,
            undo: self.doc.can_undo(),
            redo: self.doc.can_redo(),
        })?)
    }
}

#[cfg(target_arch = "wasm32")]
mod browser {
    use super::*;
    use wasm_bindgen::prelude::*;
    #[wasm_bindgen]
    pub struct FileDigest(Sha256);
    #[wasm_bindgen]
    impl FileDigest {
        #[wasm_bindgen(constructor)]
        pub fn start() -> Self {
            Self(Sha256::new())
        }
        pub fn update(&mut self, chunk: &[u8]) {
            self.0.update(chunk);
        }
        pub fn finish(&self) -> String {
            format!("{:x}", self.0.clone().finalize())
        }
    }
    #[wasm_bindgen]
    pub fn asset_media(prefix: &[u8], size: u32) -> std::result::Result<String, String> {
        original_media(prefix, size.into())
            .map(|m| m.to_string())
            .map_err(|e| e.to_string())
    }
    #[wasm_bindgen]
    pub fn upload_plan(
        body: &str,
        hash: &str,
        size: u32,
        media: &str,
        resuming: bool,
    ) -> std::result::Result<String, String> {
        UploadPlan::json(body, hash, size.into(), media, resuming).map_err(|e| e.to_string())
    }
    #[wasm_bindgen]
    pub fn inspect_image(bytes: &[u8]) -> std::result::Result<String, String> {
        let source = ImageSource::inspect(bytes).map_err(|e| e.to_string())?;
        serde_json::to_string(&source).map_err(|e| e.to_string())
    }
    #[wasm_bindgen]
    pub fn note_version(header: &str) -> std::result::Result<String, String> {
        let entry: Entry = serde_json::from_str(header).map_err(|e| e.to_string())?;
        entry.wire_version().map_err(|e| e.to_string())
    }
    #[wasm_bindgen]
    impl Session {
        pub fn add_to_directory(
            &self,
            data: &[u8],
            retry: bool,
        ) -> std::result::Result<Vec<u8>, String> {
            self.add_to(data, retry).map_err(|e| e.to_string())
        }
        pub fn from_cloud(
            id: &str,
            snapshot: &[u8],
            now: f64,
        ) -> std::result::Result<Self, String> {
            Self::download(id, snapshot, now).map_err(|e| e.to_string())
        }
        pub fn copy_note(&self, title: &str, now: f64) -> std::result::Result<Self, String> {
            self.duplicate(title, now).map_err(|e| e.to_string())
        }
        pub fn updates_since(&self, version: &str) -> std::result::Result<Vec<u8>, String> {
            self.updates(version).map_err(|e| e.to_string())
        }
        pub fn merge_remote(
            &mut self,
            update: &[u8],
            now: f64,
        ) -> std::result::Result<bool, String> {
            self.merge_with(update, now, |_, _| Ok(()))
                .map_err(|e| e.to_string())
        }
        pub fn version_json(&self) -> std::result::Result<String, String> {
            self.entry().wire_version().map_err(|e| e.to_string())
        }

        pub fn header(&self) -> String {
            serde_json::to_string(self.entry()).unwrap()
        }
        pub fn new_note(
            seed: &str,
            now: f64,
            asset: Option<String>,
        ) -> std::result::Result<Self, String> {
            Self::create(seed, now, asset).map_err(|e| e.to_string())
        }
        pub fn open(
            entry: &str,
            logs: Vec<js_sys::Uint8Array>,
        ) -> std::result::Result<Self, String> {
            let header = serde_json::from_str(entry).map_err(|e| e.to_string())?;
            Self::recover(header, logs.iter().map(|v| v.to_vec()).collect())
                .map_err(|e| e.to_string())
        }
        pub fn apply(&mut self, action: &str, now: f64) -> std::result::Result<bool, String> {
            self.edit(action, now).map_err(|e| e.to_string())
        }
        pub fn preview_erase(&mut self, batch: &str) -> std::result::Result<String, String> {
            self.erase_preview(batch).map_err(|e| e.to_string())
        }
        pub fn abort_erase(&mut self) -> std::result::Result<String, String> {
            self.cancel_erase().map_err(|e| e.to_string())
        }
        pub fn select_lasso(&self, query: &str) -> std::result::Result<String, String> {
            self.lasso_select(query).map_err(|e| e.to_string())
        }
        pub fn read_edit(&mut self) -> std::result::Result<String, String> {
            self.edit_view().map_err(|e| e.to_string())
        }
        pub fn read_deleted_ink(&self, id: &str) -> std::result::Result<String, String> {
            self.deleted_ink(id).map_err(|e| e.to_string())
        }
        pub fn reference_revision(&self) -> u64 {
            self.asset_revision()
        }
        pub fn required_assets(&self) -> Vec<String> {
            self.assets()
                .iter()
                .filter(|(_, usage)| usage.required)
                .map(|(k, _)| k.to_hex())
                .collect()
        }
        pub fn referenced_assets(&self) -> Vec<String> {
            self.asset_keys()
        }
        pub fn read(&self) -> std::result::Result<String, String> {
            self.view().map_err(|e| e.to_string())
        }
        pub fn update(&self) -> Vec<u8> {
            self.bytes().to_vec()
        }
        pub fn export_snapshot(&self) -> std::result::Result<Vec<u8>, String> {
            self.snapshot().map_err(|e| e.to_string())
        }
        pub fn finish_compaction(&mut self) {
            self.mark_compacted();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::Session;
    use serde_json::{Value, json};

    #[test]
    fn highlighter_survives_download_and_filtered_erase() {
        let mut session = Session::create(r#"{"title":"Ink","pages":[]}"#, 1., None).unwrap();
        let view = |s: &Session| serde_json::from_str::<Value>(&s.view().unwrap()).unwrap();
        let page = view(&session)["pages"][0]["id"].clone();
        for (multiply, thinning) in [(false, 5.0 / 9.0), (true, 0.0)] {
            let pen = json!({"type":"pen","page":page,"multiply":multiply,"thinning":thinning,"color":0x80ffeb3bu32,
                             "samples":[[0.1,0.5,0.1],[0.9,0.5,0.9]],"width":0.025});
            assert!(session.edit(&pen.to_string(), 2.).unwrap());
        }
        let mut copy =
            Session::download(&session.entry().id, &session.snapshot().unwrap(), 3.).unwrap();
        let ink = &view(&copy)["pages"][0]["ink"];
        assert_eq!(ink[0]["multiply"], false);
        assert_eq!(ink[1]["multiply"], true);
        assert_eq!(ink[1]["paths"][0][0][2], ink[1]["paths"][0][1][2]);
        let erase_normal = json!({"type":"erase","page":page,"samples":[[0.5,0.5,0.5]],
                           "partial":false,"filter":"normal","radius":0.02})
        .to_string();
        let normal_changes: Value =
            serde_json::from_str(&copy.erase_preview(&erase_normal).unwrap()).unwrap();
        assert_eq!(normal_changes.as_array().unwrap().len(), 1);
        assert_eq!(normal_changes[0]["id"], ink[0]["id"]);
        copy.cancel_erase().unwrap();
        let erase = json!({"type":"erase","page":page,"samples":[[0.5,0.5,0.5]],
                           "partial":false,"filter":"multiply","radius":0.02})
        .to_string();
        let changes: Value = serde_json::from_str(&copy.erase_preview(&erase).unwrap()).unwrap();
        assert_eq!(changes.as_array().unwrap().len(), 1);
        assert_eq!(changes[0]["id"], ink[1]["id"]);
        assert!(copy.edit(&erase, 4.).unwrap());
        assert_eq!(view(&copy)["pages"][0]["ink"][0], ink[0]);
    }

    #[test]
    fn erase_preview_updates_and_cancel_restores_without_saving() {
        let mut session = Session::create(r#"{"title":"Ink","pages":[]}"#, 1., None).unwrap();
        let initial: Value = serde_json::from_str(&session.view().unwrap()).unwrap();
        let page = initial["pages"][0]["id"].as_str().unwrap().to_owned();
        let pen = json!({
            "type": "pen",
            "thinning": 5.0 / 9.0,
            "multiply": false,
            "page": page,
            "samples": [[0.1, 0.5, 0.5], [0.9, 0.5, 0.5]],
            "width": 0.01,
            "color": 0xff305cb8u32
        });
        assert!(session.edit(&pen.to_string(), 2.).unwrap());
        let pos_after_pen = session.entry().position;
        let drawn: Value = serde_json::from_str(&session.view().unwrap()).unwrap();
        let stroke_id = drawn["pages"][0]["ink"][0]["id"]
            .as_str()
            .unwrap()
            .to_owned();
        let orig_paths = drawn["pages"][0]["ink"][0]["paths"].clone();

        // Live partial erase across midpoint splits the stroke without mutating Loro or position.
        let batch = json!({
            "page": page,
            "samples": [[0.5, 0.4, 0.5], [0.5, 0.6, 0.5]],
            "partial": true,
            "filter": "all",
            "radius": 0.04
        });
        let deltas: Value =
            serde_json::from_str(&session.erase_preview(&batch.to_string()).unwrap()).unwrap();
        assert_eq!(deltas.as_array().unwrap().len(), 1);
        assert_eq!(deltas[0]["id"], stroke_id);
        assert_eq!(deltas[0]["paths"].as_array().unwrap().len(), 2);
        assert_eq!(session.entry().position, pos_after_pen);

        // Cancel restores the exact original visible paths.
        let restored: Value = serde_json::from_str(&session.cancel_erase().unwrap()).unwrap();
        assert_eq!(restored.as_array().unwrap().len(), 1);
        assert_eq!(restored[0]["id"], stroke_id);
        assert_eq!(restored[0]["paths"], orig_paths);
        assert_eq!(session.entry().position, pos_after_pen);

        // Preview followed by final commit persists the erasure in one edit.
        let _: Value =
            serde_json::from_str(&session.erase_preview(&batch.to_string()).unwrap()).unwrap();
        let finish = json!({
            "type": "erase",
            "page": page,
            "samples": [[0.5, 0.6, 0.5]],
            "partial": true,
            "filter": "all",
            "radius": 0.04
        });
        assert!(session.edit(&finish.to_string(), 3.).unwrap());
        assert_eq!(session.entry().position, pos_after_pen + 1);
        let result: Value = serde_json::from_str(&session.edit_view().unwrap()).unwrap();
        assert!(result.get("pages").is_none());
        assert_eq!(result["changed"], deltas);
        let after: Value = serde_json::from_str(&session.view().unwrap()).unwrap();
        assert_eq!(
            after["pages"][0]["ink"][0]["paths"]
                .as_array()
                .unwrap()
                .len(),
            2
        );
    }

    #[test]
    fn erase_commit_covers_preview_and_final_hits_and_skips_empty_edits() {
        let mut session =
            Session::create(r#"{"title":"Ink","pages":[],"blankPages":5}"#, 1., None).unwrap();
        let view: Value = serde_json::from_str(&session.view().unwrap()).unwrap();
        let page = &view["pages"][0]["id"];
        for y in [0.2, 0.8] {
            let pen = json!({"type":"pen","page":page,"thinning":5.0/9.0,"multiply":false,"samples":[[0.5,y,0.5]],"width":0.01,"color":0xff305cb8u32});
            assert!(session.edit(&pen.to_string(), 2.).unwrap());
        }
        let batch = |y: f32| {
            json!({"type":"erase","page":page,"samples":[[0.5,y,0.5]],"partial":false,"filter":"all","radius":0.04}).to_string()
        };
        session.erase_preview(&batch(0.2)).unwrap();
        assert!(session.edit(&batch(0.8), 3.).unwrap());
        let result: Value = serde_json::from_str(&session.edit_view().unwrap()).unwrap();
        assert!(result.get("pages").is_none());
        let hits = result["changed"].as_array().unwrap();
        assert_eq!(hits.len(), 2);
        assert_ne!(hits[0]["id"], hits[1]["id"]);
        assert!(hits.iter().all(|hit| hit["paths"] == json!([])));
        assert!(!session.edit(&batch(0.8), 4.).unwrap());
        let empty: Value = serde_json::from_str(&session.edit_view().unwrap()).unwrap();
        assert_eq!(empty["changed"], json!([]));
        assert!(empty.get("pages").is_none());
    }

    #[test]
    fn history_restores_ink_after_undoing_an_added_page() {
        let mut session = Session::create(r#"{"title":"Ink","pages":[]}"#, 1., None).unwrap();
        let view: Value = serde_json::from_str(&session.view().unwrap()).unwrap();
        let page = &view["pages"][0]["id"];
        let mut edit = |action: Value| -> Value {
            assert!(session.edit(&action.to_string(), 2.).unwrap());
            serde_json::from_str(&session.edit_view().unwrap()).unwrap()
        };
        let pen = edit(
            json!({"type":"pen","page":page,"thinning":5.0/9.0,"multiply":false,"samples":[[0.5,0.5,0.5]],"width":0.01,"color":0xff305cb8u32}),
        );
        edit(
            json!({"type":"erase","page":page,"samples":[[0.5,0.5,0.5]],"partial":false,"filter":"all","radius":0.04}),
        );
        let added = edit(json!({"type":"add"}));
        let back = edit(json!({"type":"undo"}));
        assert_eq!(back["entry"]["pages"], 1);
        let ink = &pen["appended"];
        assert_eq!(back["pages"][0]["id"], *page);
        assert!(back["pages"][0].get("ink").is_none());
        let restored = edit(json!({"type":"undo"}));
        assert_eq!(
            restored["changed"],
            json!([{"page":page,"id":ink["id"],"paths":ink["paths"],
                    "color":ink["color"],"multiply":ink["multiply"]}])
        );
        assert_eq!(
            edit(json!({"type":"redo"}))["changed"][0]["paths"],
            json!([])
        );
        assert_eq!(edit(json!({"type":"redo"}))["pages"][1], added["added"]);
    }

    #[test]
    fn blank_note_respects_page_count_and_rejects_out_of_range() {
        let session =
            Session::create(r#"{"title":"Multi","pages":[],"blankPages":5}"#, 1., None).unwrap();
        let view: Value = serde_json::from_str(&session.view().unwrap()).unwrap();
        assert_eq!(view["pages"].as_array().unwrap().len(), 5);
        assert_eq!(view["entry"]["pages"], 5);
        assert!(
            Session::create(r#"{"title":"Zero","pages":[],"blankPages":0}"#, 1., None).is_err()
        );
        assert!(
            Session::create(
                r#"{"title":"TooMany","pages":[],"blankPages":101}"#,
                1.,
                None
            )
            .is_err()
        );
    }

    #[test]
    fn page_management_rotate_move_delete_and_restore() {
        let mut session =
            Session::create(r#"{"title":"Pages","pages":[],"blankPages":2}"#, 1., None).unwrap();
        let v0: Value = serde_json::from_str(&session.view().unwrap()).unwrap();
        let p0 = v0["pages"][0]["id"].as_str().unwrap().to_owned();
        let p1 = v0["pages"][1]["id"].as_str().unwrap().to_owned();
        let pen = json!({
            "type": "pen",
            "thinning": 5.0 / 9.0,
            "multiply": false,
            "page": p0,
            "samples": [[0.2, 0.3, 0.5], [0.7, 0.3, 0.5]],
            "width": 0.01,
            "color": 0xff3553cdu32
        });
        assert!(session.edit(&pen.to_string(), 2.).unwrap());
        assert!(
            session
                .edit(
                    &json!({"type":"rotate","page":p0,"rotation":90}).to_string(),
                    3.
                )
                .unwrap()
        );
        let rotated: Value = serde_json::from_str(&session.edit_view().unwrap()).unwrap();
        assert_eq!(rotated["pages"][0]["rotation"], 90);
        assert!(rotated["pages"][0].get("ink").is_none());
        assert!(
            session
                .edit(&json!({"type":"move","page":p0,"to":1}).to_string(), 4.)
                .unwrap()
        );
        let moved: Value = serde_json::from_str(&session.edit_view().unwrap()).unwrap();
        assert_eq!(moved["pages"][1]["id"], p0);
        assert!(
            moved["pages"]
                .as_array()
                .unwrap()
                .iter()
                .all(|p| p.get("ink").is_none())
        );
        let v1: Value = serde_json::from_str(&session.view().unwrap()).unwrap();
        assert_eq!(v1["pages"][0]["id"], p1);
        assert_eq!(v1["pages"][1]["id"], p0);
        assert_eq!(v1["pages"][1]["rotation"], 90);

        assert!(
            session
                .edit(&json!({"type":"deletePage","page":p0}).to_string(), 5.)
                .unwrap()
        );
        let v2: Value = serde_json::from_str(&session.edit_view().unwrap()).unwrap();
        assert_eq!(v2["pages"].as_array().unwrap().len(), 1);
        assert_eq!(v2["deleted"].as_array().unwrap().len(), 1);
        assert_eq!(v2["deleted"][0]["id"], p0);
        assert_eq!(v2["deleted"][0]["rotation"], 90);
        assert_eq!(v2["deleted"][0]["strokes"], 1);
        assert!(v2["deleted"][0].get("ink").is_none());
        let preview: Value = serde_json::from_str(&session.deleted_ink(&p0).unwrap()).unwrap();
        assert_eq!(preview, v1["pages"][1]["ink"]);
        assert!(session.deleted_ink(&p1).is_err());
        let full: Value = serde_json::from_str(&session.view().unwrap()).unwrap();
        assert_eq!(full["deleted"], v2["deleted"]);

        assert!(
            session
                .edit(&json!({"type":"restorePage","page":p0}).to_string(), 6.)
                .unwrap()
        );
        let v3: Value = serde_json::from_str(&session.edit_view().unwrap()).unwrap();
        assert!(v3["pages"][0].get("ink").is_none());
        assert_eq!(v3["pages"][1]["ink"], preview);
        assert_eq!(v3["pages"].as_array().unwrap().len(), 2);
        assert_eq!(v3["deleted"].as_array().unwrap().len(), 0);
        assert_eq!(v3["pages"][1]["id"], p0);
        assert_eq!(v3["pages"][1]["rotation"], 90);
        assert_eq!(v3["pages"][1]["ink"].as_array().unwrap().len(), 1);
    }
}
