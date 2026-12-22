//! One local NoteDoc session for both hosts. Only the host owns I/O and the write lock.
mod directory;
pub use directory::{change_directory, directory};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use shared_core::{
    Canvas, Eraser, InkPoint, NoteDoc, PageKind, PdfSource, Pen, Points, Rotation, WriterState,
    parse_id,
};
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
    },
}
fn points(raw: Vec<[f32; 3]>) -> shared_core::Result<Points> {
    Points::new(
        &raw.into_iter()
            .map(|[u, v, pressure]| InkPoint { u, v, pressure })
            .collect::<Vec<_>>(),
    )
}
#[derive(Serialize)]
struct Ink {
    color: u32,
    paths: Vec<Vec<[f64; 3]>>,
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
}

impl Session {
    pub fn create(seed: &str, now: f64) -> Result<Self> {
        let Seed {
            title,
            asset,
            pages,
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
            doc.add_page(PageKind::Canvas(Canvas::A4))?;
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
        })
    }
    pub fn edit(&mut self, action: &str, now: f64) -> Result<bool> {
        let before = self.doc.version();
        match serde_json::from_str(action)? {
            Action::Add => {
                self.doc.add_page(PageKind::default())?;
            }
            Action::Undo => {
                self.doc.undo()?;
            }
            Action::Redo => {
                self.doc.redo()?;
            }
            Action::Pen {
                page,
                samples,
                width,
                color,
            } => {
                let pen = Pen::new(color, width, Pen::default().thinning())?;
                self.doc
                    .add_stroke(parse_id(&page)?, points(samples)?, pen)?;
            }
            Action::Erase {
                page,
                samples,
                radius,
                partial,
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
                    None,
                    &points(samples)?,
                    true,
                )?;
            }
        }
        if self.doc.version() == before {
            return Ok(false);
        }
        self.pending = self.doc.updates_since(&before)?;
        let writer = self.doc.writer_state();
        self.entry.position += 1;
        self.entry.modified = now;
        self.entry.pages = self.doc.view()?.visible_pages().count();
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
                ink: p
                    .visible_strokes()
                    .map(|s| Ink {
                        color: s.pen.color,
                        paths: s.visible_paths().collect(),
                    })
                    .collect(),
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
        pub fn read(&self) -> std::result::Result<String, String> {
            self.view().map_err(|e| e.to_string())
        }
        pub fn update(&self) -> Vec<u8> {
            self.bytes().to_vec()
        }
    }
}
