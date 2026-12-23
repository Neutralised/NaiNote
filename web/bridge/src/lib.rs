//! One local NoteDoc session for both hosts. Only the host owns I/O and the write lock.
mod directory;
pub use directory::{change_directory, directory};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use shared_core::{
    Canvas, Eraser, InkPoint, InkRange, InkUpdate, NoteDoc, PageKind, PdfSource, Pen, Points,
    Rotation, Stroke, Uuid, WriterState, parse_id,
};
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::error::Error;

type Result<T> = std::result::Result<T, Box<dyn Error>>;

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
#[derive(Deserialize)]
struct Source {
    bounds: [f64; 4],
    unit: f64,
    rotation: i64,
}
#[derive(Deserialize)]
struct Seed {
    title: String,
    asset: Option<String>,
    pages: Vec<Source>,
    #[serde(rename = "blankPages", default)]
    blank_pages: Option<usize>,
}
#[derive(Deserialize)]
#[serde(tag = "type", rename_all = "camelCase")]
enum Action {
    Add,
    Undo,
    Redo,
    Pen {
        page: String,
        samples: Vec<[f32; 3]>,
        width: f32,
        color: u32,
    },
    Erase {
        page: String,
        samples: Vec<[f32; 3]>,
        partial: bool,
        radius: f64,
        #[serde(default)]
        window: Option<[f64; 4]>,
    },
}
#[derive(Deserialize)]
struct EraseBatch {
    page: String,
    samples: Vec<[f32; 3]>,
    partial: bool,
    radius: f64,
    #[serde(default)]
    window: Option<[f64; 4]>,
}
#[derive(Serialize)]
struct InkDelta {
    page: String,
    id: String,
    paths: Vec<Vec<[f64; 3]>>,
}
fn points(raw: Vec<[f32; 3]>) -> shared_core::Result<Points> {
    Points::new(
        &raw.into_iter()
            .map(|[u, v, pressure]| InkPoint { u, v, pressure })
            .collect::<Vec<_>>(),
    )
}
fn paths_for_visible(stroke: &Stroke, visible: &[InkRange]) -> Vec<Vec<[f64; 3]>> {
    if visible.is_empty() {
        return Vec::new();
    }
    let end = (stroke.points.iter().len().max(2) - 1) as f64;
    let mut cuts = Vec::new();
    let mut cursor = 0.0;
    for span in visible {
        if cursor < span.start {
            cuts.push(InkRange {
                start: cursor,
                end: span.start,
            });
        }
        cursor = span.end;
    }
    if cursor < end {
        cuts.push(InkRange { start: cursor, end });
    }
    let mut partial_erases = BTreeMap::new();
    if !cuts.is_empty() {
        partial_erases.insert(Uuid::nil(), cuts);
    }
    let projected = Stroke {
        object_id: stroke.object_id,
        points: stroke.points.clone(),
        pen: stroke.pen,
        creation_undone: false,
        erased_by: BTreeSet::new(),
        partial_erases,
    };
    projected.visible_paths().collect()
}
#[derive(Serialize)]
struct Ink {
    id: String,
    color: u32,
    paths: Vec<Vec<[f64; 3]>>,
}
impl From<&Stroke> for Ink {
    fn from(s: &Stroke) -> Self {
        Self {
            id: s.object_id.to_string(),
            color: s.pen.color,
            paths: s.visible_paths().collect(),
        }
    }
}
#[derive(Serialize)]
struct Sheet {
    id: String,
    height: f64,
    pdf: Option<u32>,
    rotation: u16,
    ink: Vec<Ink>,
}
#[derive(Serialize)]
struct View<'a> {
    entry: &'a Entry,
    pages: Vec<Sheet>,
    undo: bool,
    redo: bool,
}

#[cfg_attr(target_arch = "wasm32", wasm_bindgen::prelude::wasm_bindgen)]
pub struct Session {
    doc: NoteDoc,
    entry: Entry,
    pending: Vec<u8>,
    pub(crate) title: String,
    appended: Option<(String, Stroke)>,
    erase_cache: Option<HashMap<Uuid, Stroke>>,
}

impl Session {
    pub fn create(seed: &str, now: f64) -> Result<Self> {
        let Seed {
            title,
            asset,
            pages,
            blank_pages,
        } = serde_json::from_str(seed)?;
        let title = shared_core::WorkspaceDoc::parse_title(&title)?.to_owned();
        if pages.len() > 2000 || asset.is_some() == pages.is_empty() {
            return Err("invalid note".into());
        }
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
        doc.clear_history();
        let pending = doc.snapshot()?;
        let writer = doc.writer_state();
        let entry = Entry {
            id: doc.id().to_string(),
            asset,
            position: 0,
            modified: now,
            pages: doc.view()?.visible_pages().count(),
            peer: writer.peer_id().to_string(),
            next: writer.next_counter(),
            version: doc.version().encode(),
        };
        Ok(Self {
            doc,
            entry,
            pending,
            title,
            appended: None,
            erase_cache: None,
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
        for page in doc.view()?.pages {
            if let PageKind::Pdf(src) = page.kind
                && entry.asset.as_deref() != Some(src.hash())
            {
                return Err("wrong PDF".into());
            }
        }
        Ok(Self {
            doc,
            entry,
            pending: vec![],
            title: String::new(),
            appended: None,
            erase_cache: None,
        })
    }
    fn project_updates(cache: &HashMap<Uuid, Stroke>, updates: Vec<InkUpdate>) -> Vec<InkDelta> {
        updates
            .into_iter()
            .filter_map(|u| {
                let stroke = cache.get(&u.object_id)?;
                Some(InkDelta {
                    page: u.unit_id.to_string(),
                    id: u.object_id.to_string(),
                    paths: paths_for_visible(stroke, &u.visible),
                })
            })
            .collect()
    }
    pub fn erase_preview(&mut self, batch: &str) -> Result<String> {
        let EraseBatch {
            page,
            samples,
            partial,
            radius,
            window,
        } = serde_json::from_str(batch)?;
        let page_id = parse_id(&page)?;
        let mode = if partial {
            Eraser::Partial
        } else {
            Eraser::Whole
        };
        let pts = points(samples)?;
        let fresh = self.erase_cache.is_none();
        if fresh {
            let note = self.doc.view()?;
            let strokes = note
                .visible_pages()
                .find(|p| p.unit_id == page_id)
                .map(|p| {
                    p.visible_strokes()
                        .map(|s| (s.object_id, s.clone()))
                        .collect()
                })
                .unwrap_or_default();
            self.erase_cache = Some(strokes);
        }
        let (updates, _) = match self
            .doc
            .erase_batch(page_id, mode, radius, window, &pts, false)
        {
            Ok(res) => res,
            Err(e) => {
                if fresh {
                    self.erase_cache = None;
                }
                return Err(e.into());
            }
        };
        let deltas = self
            .erase_cache
            .as_ref()
            .map(|c| Self::project_updates(c, updates))
            .unwrap_or_default();
        Ok(serde_json::to_string(&deltas)?)
    }
    pub fn cancel_erase(&mut self) -> Result<String> {
        let updates = self.doc.cancel_erase();
        let deltas = self
            .erase_cache
            .take()
            .map(|c| Self::project_updates(&c, updates))
            .unwrap_or_default();
        Ok(serde_json::to_string(&deltas)?)
    }
    pub fn edit(&mut self, action: &str, now: f64) -> Result<bool> {
        self.appended = None;
        let before = self.doc.version();
        let mut pages_changed = false;
        match serde_json::from_str(action)? {
            Action::Add => {
                self.doc.add_page(PageKind::default())?;
                pages_changed = true;
            }
            Action::Undo => {
                self.doc.undo()?;
                pages_changed = true;
            }
            Action::Redo => {
                self.doc.redo()?;
                pages_changed = true;
            }
            Action::Pen {
                page,
                samples,
                width,
                color,
            } => {
                let pen = Pen::new(color, width, Pen::default().thinning())?;
                let points = points(samples)?;
                let object_id = self.doc.add_stroke(parse_id(&page)?, points.clone(), pen)?;
                self.appended = Some((
                    page,
                    Stroke {
                        object_id,
                        points,
                        pen,
                        creation_undone: false,
                        erased_by: BTreeSet::new(),
                        partial_erases: BTreeMap::new(),
                    },
                ));
            }
            Action::Erase {
                page,
                samples,
                radius,
                partial,
                window,
            } => {
                let mode = if partial {
                    Eraser::Partial
                } else {
                    Eraser::Whole
                };
                self.doc.erase_batch(
                    parse_id(&page)?,
                    mode,
                    radius,
                    window,
                    &points(samples)?,
                    true,
                )?;
                self.erase_cache = None;
            }
        }
        if self.doc.version() == before {
            return Ok(false);
        }
        self.pending = self.doc.updates_since(&before)?;
        let writer = self.doc.writer_state();
        self.entry.position += 1;
        self.entry.modified = now;
        if pages_changed {
            self.entry.pages = self.doc.view()?.visible_pages().count();
        }
        self.entry.peer = writer.peer_id().to_string();
        self.entry.next = writer.next_counter();
        self.entry.version = self.doc.version().encode();
        Ok(true)
    }
    pub fn add_to(&self, data: &[u8]) -> Result<Vec<u8>> {
        let add = serde_json::json!({"type":"add","id":self.entry.id,"title":self.title});
        Ok(change_directory(data, &add.to_string())?)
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
    /// A pen edit appends exactly one object. Open and retry always read the full view.
    pub fn edit_view(&mut self) -> Result<String> {
        let Some((page, stroke)) = self.appended.take() else {
            return self.view();
        };
        #[derive(Serialize)]
        struct Append<'a> {
            entry: &'a Entry,
            page: String,
            appended: Ink,
            undo: bool,
            redo: bool,
        }
        Ok(serde_json::to_string(&Append {
            entry: &self.entry,
            page,
            appended: Ink::from(&stroke),
            undo: self.doc.can_undo(),
            redo: self.doc.can_redo(),
        })?)
    }
    pub fn view(&self) -> Result<String> {
        let note = self.doc.view()?;
        let pages = note
            .visible_pages()
            .map(|p| Sheet {
                id: p.unit_id.to_string(),
                height: p.kind.height(),
                rotation: p.extra_rotation as u16,
                pdf: match &p.kind {
                    PageKind::Pdf(src) => Some(src.page_index),
                    _ => None,
                },
                ink: p.visible_strokes().map(Ink::from).collect(),
            })
            .collect();
        Ok(serde_json::to_string(&View {
            entry: &self.entry,
            pages,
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
    impl Session {
        pub fn new_note(seed: &str, now: f64) -> std::result::Result<Self, String> {
            Self::create(seed, now).map_err(|e| e.to_string())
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
        pub fn read_edit(&mut self) -> std::result::Result<String, String> {
            self.edit_view().map_err(|e| e.to_string())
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
    fn erase_preview_updates_and_cancel_restores_without_saving() {
        let mut session = Session::create(r#"{"title":"Ink","pages":[]}"#, 1.).unwrap();
        let initial: Value = serde_json::from_str(&session.view().unwrap()).unwrap();
        let page = initial["pages"][0]["id"].as_str().unwrap().to_owned();
        let pen = json!({
            "type": "pen",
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
            "radius": 0.04
        });
        assert!(session.edit(&finish.to_string(), 3.).unwrap());
        assert_eq!(session.entry().position, pos_after_pen + 1);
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
    fn blank_note_respects_page_count_and_rejects_out_of_range() {
        let session =
            Session::create(r#"{"title":"Multi","pages":[],"blankPages":5}"#, 1.).unwrap();
        let view: Value = serde_json::from_str(&session.view().unwrap()).unwrap();
        assert_eq!(view["pages"].as_array().unwrap().len(), 5);
        assert_eq!(view["entry"]["pages"], 5);
        assert!(Session::create(r#"{"title":"Zero","pages":[],"blankPages":0}"#, 1.).is_err());
        assert!(Session::create(r#"{"title":"TooMany","pages":[],"blankPages":101}"#, 1.).is_err());
    }
}
