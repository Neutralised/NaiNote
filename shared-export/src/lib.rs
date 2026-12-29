//! Platform-independent Markdown ZIP writer for a frozen note.
mod projection;
mod svg;
mod text;
pub use projection::{Projection, hash, internal_links};
use serde_json::{Value, json};
use shared_core::{
    AssetHash, BookmarkTarget, ExportUnit, Page, PageKind, Paper, Uuid, WireVersion,
};
use std::{
    collections::{BTreeMap, BTreeSet},
    io::{Seek, Write},
};
use zip::{ZipWriter, write::SimpleFileOptions};
#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("invalid original")]
    InvalidOriginal,
    #[error("cancelled")]
    Cancelled,
    #[error("{0}")]
    Render(String),
    #[error(transparent)]
    Output(#[from] std::io::Error),
}
type Result<T> = std::result::Result<T, Error>;
fn error(e: impl std::fmt::Display) -> Error {
    Error::Render(e.to_string())
}
fn page_path(id: Uuid) -> String {
    format!("assets/pages/{id}.svg")
}

pub type PageGroups = BTreeMap<(u32, u16), Vec<Page>>;
pub type Originals = BTreeMap<AssetHash, PageGroups>;
/// Add each image once, compose text and canvases, then supply the requested
/// PDF backgrounds one group at a time before finishing the archive.
pub struct Archive<W: Write + Seek> {
    zip: ZipWriter<W>,
    images: BTreeMap<AssetHash, String>,
    units: Vec<Value>,
    outline: Vec<Value>,
    warnings: BTreeSet<Uuid>,
    page_order: Vec<(Uuid, usize)>,
    index: String,
}
impl<W: Write + Seek> Archive<W> {
    pub fn new(writer: W) -> Self {
        Self {
            zip: ZipWriter::new(writer),
            images: BTreeMap::new(),
            units: vec![],
            outline: vec![],
            warnings: BTreeSet::new(),
            page_order: vec![],
            index: String::new(),
        }
    }
    /// The caller supplies an already validated original and verifies its digest.
    pub fn image(&mut self, hash: AssetHash, bytes: &[u8]) -> Result<()> {
        let ext = shared_core::media::image_type(bytes)
            .map_err(|_| Error::InvalidOriginal)?
            .extension();
        let path = format!("assets/images/{hash}.{ext}");
        // PNG, JPEG and WebP already contain compressed data.
        self.zip
            .start_file(
                &path,
                SimpleFileOptions::default().compression_method(zip::CompressionMethod::Stored),
            )
            .map_err(error)?;
        self.zip.write_all(bytes)?;
        self.images.insert(hash, path);
        Ok(())
    }
    pub fn background(&mut self, page: &Page, png: &[u8], warn: bool) -> Result<()> {
        self.file(&page_path(page.unit_id))?;
        svg::page(&mut self.zip, page, None, Some(png))?;
        if warn {
            self.warnings.insert(page.unit_id);
        }
        Ok(())
    }
    fn file(&mut self, path: &str) -> Result<()> {
        self.zip
            .start_file(
                path,
                SimpleFileOptions::default().compression_method(zip::CompressionMethod::Deflated),
            )
            .map_err(error)
    }
    fn sheet(
        &mut self,
        page: Page,
        paper: Option<Paper>,
        originals: &mut Originals,
    ) -> Result<Value> {
        let id = page.unit_id;
        let path = page_path(id);
        let mut meta = json!({"unitId":id,"path":path,"rotation":page.extra_rotation as u16});
        match &page.kind {
            PageKind::Canvas(_) => {
                self.file(&path)?;
                svg::page(&mut self.zip, &page, paper, None)?;
                meta["kind"] = json!("canvasPage");
            }
            PageKind::Pdf(src) => {
                self.page_order.push((id, self.units.len() + 1));
                meta["kind"] = json!("pdfPage");
                meta["pageIndex"] = json!(src.page_index);
                originals
                    .entry(AssetHash::parse(src.hash()).map_err(error)?)
                    .or_default()
                    .entry((
                        src.page_index,
                        (src.rotation as u16 + page.extra_rotation as u16) % 360,
                    ))
                    .or_default()
                    .push(page);
            }
        }
        Ok(meta)
    }
    pub fn compose(
        mut self,
        plan: Projection,
        cancelled: impl Fn() -> bool,
    ) -> Result<(Self, Originals)> {
        let view = plan.view;
        let links = text::Links(plan.targets);
        let check = || {
            if cancelled() {
                Err(Error::Cancelled)
            } else {
                Ok(())
            }
        };
        let mut originals = Originals::new();
        for bookmark in view.bookmarks {
            check()?;
            let target = match bookmark.target {
                BookmarkTarget::Group => Value::Null,
                BookmarkTarget::Unit(id, point) => {
                    json!({"unitId":id,"point":point.map(|(x,y)|[x,y])})
                }
                BookmarkTarget::Block(id, block) => json!({"unitId":id,"blockId":block}),
            };
            self.outline.push(json!({"bookmarkId":bookmark.id,"parentId":bookmark.parent,"title":bookmark.title,"target":target}));
        }
        for (i, unit) in view.units.into_iter().enumerate() {
            check()?;
            let id = match &unit {
                ExportUnit::Page(p, _) => p.unit_id,
                ExportUnit::Markdown { section, .. } => section.id,
            };
            let anchor = links.anchor("unit", id);
            if !anchor.is_empty() {
                self.index.push_str(&format!("{anchor}\n\n"));
            }
            match unit {
                ExportUnit::Page(page, paper) => {
                    self.index
                        .push_str(&format!("![第 {} 页]({})\n\n", i + 1, page_path(id)));
                    let meta = self.sheet(page, paper, &mut originals)?;
                    self.units.push(meta);
                }
                ExportUnit::Markdown { section, sheets } => {
                    let mut blocks = vec![];
                    let mut previous = None;
                    let mut blocks_iter = section.blocks.into_iter().peekable();
                    while let Some(b) = blocks_iter.next() {
                        check()?;
                        let mut row = json!({"kind":b.kind,"style":b.style,"checked":b.checked,"spans":b.spans});
                        // The manifest must not expose destinations omitted from index.md.
                        if let Some(marks) =
                            row["style"].get_mut("marks").and_then(Value::as_array_mut)
                        {
                            marks.retain(|m| m[2] != "link" || !links.missing(&m[3]));
                        }
                        if let Some(spans) = row["spans"].as_array_mut() {
                            for span in spans {
                                if links.missing(&span["attrs"]["link"])
                                    && let Some(attrs) = span["attrs"].as_object_mut()
                                {
                                    attrs.remove("link");
                                }
                            }
                        }
                        let mut anchor = String::new();
                        if let Some(block) = b.id {
                            previous = Some(block);
                            row["blockId"] = json!(block);
                            if b.style["type"] != "tableDelimiter" && b.style["type"] != "setext" {
                                anchor = links.anchor("block", block);
                            }
                        } else {
                            row["key"] = match previous {
                                Some(prev) => json!([id, "after", prev]),
                                None => json!([id, "start"]),
                            };
                        }
                        // A GFM delimiter row cannot contain inline HTML.
                        if (b.style["type"] == "tableHead"
                            || blocks_iter
                                .peek()
                                .is_some_and(|next| next.style["type"] == "setext"))
                            && let Some(delimiter) = blocks_iter.peek().and_then(|row| row.id)
                        {
                            anchor.push_str(&links.anchor("block", delimiter));
                        }
                        let path = match b.kind.as_str() {
                            "imageBlock" => Some(
                                self.images
                                    .get(&hash(&b)?)
                                    .ok_or(Error::InvalidOriginal)?
                                    .clone(),
                            ),
                            "inkBlock" => {
                                let block = b.id.ok_or_else(|| error("missing ink block id"))?;
                                let path = format!("assets/ink/{block}.svg");
                                self.file(&path)?;
                                let (height, _) =
                                    b.ink_layout.ok_or_else(|| error("missing ink layout"))?;
                                svg::block(&mut self.zip, &b, height)?;
                                Some(path)
                            }
                            _ => None,
                        };
                        links.write(&mut self.index, b, anchor, path.as_deref())?;
                        if let Some(path) = path {
                            row["path"] = json!(path);
                        }
                        blocks.push(row);
                    }
                    self.index.push('\n');
                    let mut ink = vec![];
                    for (n, page) in sheets.into_iter().enumerate() {
                        check()?;
                        if page.visible_strokes().next().is_none() {
                            continue;
                        }
                        self.index.push_str(&format!(
                            "![章节手写批注 {}]({})\n\n",
                            n + 1,
                            page_path(page.unit_id)
                        ));
                        ink.push(self.sheet(page, None, &mut originals)?);
                    }
                    let mut unit = json!({"kind":"markdownSection","unitId":id,"standalone":section.standalone});
                    unit["blocks"] = Value::Array(blocks);
                    unit["sheets"] = Value::Array(ink);
                    self.units.push(unit);
                }
            }
        }
        Ok((self, originals))
    }
    pub fn finish(
        mut self,
        id: Uuid,
        title: &str,
        version: &WireVersion,
        unsynced_local_edits: bool,
    ) -> Result<W> {
        self.file("index.md")?;
        for &(id, position) in &self.page_order {
            if self.warnings.contains(&id) {
                writeln!(
                    self.zip,
                    "> 第 {position} 项的[页面]({})有批注或表单缺少外观，请查看原件。\n",
                    page_path(id)
                )?;
            }
        }
        self.zip.write_all(self.index.as_bytes())?;
        self.file("manifest.json")?;
        let mut manifest = json!({"formatVersion":1,"docId":id,"title":title,"version":version,"unsyncedLocalEdits":unsynced_local_edits,"images":self.images,"missingAppearancePages":self.warnings});
        manifest["units"] = Value::Array(self.units);
        manifest["outline"] = Value::Array(self.outline);
        serde_json::to_writer(&mut self.zip, &manifest).map_err(error)?;
        let mut file = self.zip.finish().map_err(error)?;
        file.flush()?;
        Ok(file)
    }
}
