//! Portable Markdown archives built only from the submission's frozen replica.
mod pdf;
mod svg;
mod text;
use super::{Exporter, FrozenNote, RenderError};
use crate::store::ExportFormat;
use serde_json::{Value, json};
use shared_core::{
    AssetHash, BookmarkTarget, ExportUnit, ExportView, MediaType, Page, PageKind, Paper, Uuid,
    markdown::Block,
};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs::File,
    io::{BufWriter, Write},
    sync::Arc,
};
use zip::{ZipWriter, write::SimpleFileOptions};

type Result<T> = std::result::Result<T, RenderError>;
fn error(e: impl std::fmt::Display) -> RenderError {
    RenderError::Render(e.to_string())
}
fn hash(b: &Block) -> Result<AssetHash> {
    AssetHash::parse(
        b.style["source"]["hash"]
            .as_str()
            .ok_or(RenderError::InvalidOriginal)?,
    )
    .map_err(error)
}
fn page_path(id: Uuid) -> String {
    format!("assets/pages/{id}.svg")
}

pub struct MarkdownZip;
#[async_trait::async_trait]
impl Exporter for MarkdownZip {
    fn format(&self) -> ExportFormat {
        ExportFormat::MarkdownZip
    }
    async fn render(&self, input: FrozenNote) -> Result<File> {
        let (input, view, images) = input.project().await?;
        let mut archive = Archive::new()?;
        for hash in images {
            let bytes = input.original(hash).await?;
            archive = input
                .compute(move || {
                    let ext = match shared_core::inspect_image(&bytes).map_err(error)?.0 {
                        MediaType::Jpeg => "jpg",
                        MediaType::Png => "png",
                        MediaType::Webp => "webp",
                        MediaType::Pdf => return Err(RenderError::InvalidOriginal),
                    };
                    let path = format!("assets/images/{hash}.{ext}");
                    // PNG, JPEG and WebP already contain compressed data.
                    archive
                        .zip
                        .start_file(
                            &path,
                            SimpleFileOptions::default()
                                .compression_method(zip::CompressionMethod::Stored),
                        )
                        .map_err(error)?;
                    archive.zip.write_all(&bytes)?;
                    archive.images.insert(hash, path);
                    Ok(archive)
                })
                .await?;
        }
        let (mut archive, originals) = input.compute(move || archive.compose(view)).await?;
        // Reading order is fixed in index.md and manifest.json, independent of
        // ZIP entry order. Download and parse each distinct course PDF once.
        // Dropping this future on lease loss stops the blocking renderer between pages.
        let running = Arc::new(());
        for (hash, pages) in originals {
            let lease = Arc::downgrade(&running);
            let bytes = input.original(hash).await?;
            archive = input
                .compute(move || {
                    pdf::render(bytes, &pages, lease, |page, png, warn| {
                        archive.file(&page_path(page.unit_id))?;
                        svg::page(&mut archive.zip, page, None, Some(png))?;
                        if warn {
                            archive.warnings.insert(page.unit_id);
                        }
                        Ok(())
                    })?;
                    Ok(archive)
                })
                .await?;
        }
        input
            .render_blocking(move |input| archive.finish(input))
            .await
    }
}

impl FrozenNote {
    async fn project(self) -> Result<(Self, ExportView, BTreeSet<AssetHash>)> {
        self.render_blocking(move |input| {
            let view = input.note.export_view().map_err(error)?;
            let mut images = BTreeSet::new();
            for unit in &view.units {
                if let ExportUnit::Markdown { section, .. } = unit {
                    for b in &section.blocks {
                        if b.kind == "imageBlock" {
                            images.insert(hash(b)?);
                        }
                    }
                }
            }
            Ok((input, view, images))
        })
        .await
    }
}

type Originals = BTreeMap<AssetHash, Vec<Page>>;
struct Archive {
    zip: ZipWriter<BufWriter<File>>,
    images: BTreeMap<AssetHash, String>,
    units: Vec<Value>,
    outline: Vec<Value>,
    warnings: BTreeSet<Uuid>,
    page_order: Vec<(Uuid, usize)>,
    index: String,
}
impl Archive {
    fn new() -> Result<Self> {
        Ok(Self {
            zip: ZipWriter::new(BufWriter::new(tempfile::tempfile()?)),
            images: BTreeMap::new(),
            units: vec![],
            outline: vec![],
            warnings: BTreeSet::new(),
            page_order: vec![],
            index: String::new(),
        })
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
                    .push(page);
            }
        }
        Ok(meta)
    }
    fn compose(mut self, view: ExportView) -> Result<(Self, Originals)> {
        let links = text::Links::new(&view.units);
        let mut originals = Originals::new();
        for bookmark in view.bookmarks {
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
                    let mut lines = text::Lines::default();
                    let mut blocks = vec![];
                    let mut previous = None;
                    let mut blocks_iter = section.blocks.into_iter().peekable();
                    while let Some(b) = blocks_iter.next() {
                        let mut row = json!({"kind":b.kind,"style":b.style,"checked":b.checked,"spans":b.spans});
                        let mut anchor = String::new();
                        if let Some(block) = b.id {
                            previous = Some(block);
                            row["blockId"] = json!(block);
                            if b.style["type"] != "tableDelimiter" {
                                anchor = links.anchor("block", block);
                            }
                        } else {
                            row["key"] = match previous {
                                Some(prev) => json!([id, "after", prev]),
                                None => json!([id, "start"]),
                            };
                        }
                        // A GFM delimiter row cannot contain inline HTML.
                        if b.style["type"] == "tableHead"
                            && let Some(delimiter) = blocks_iter.peek().and_then(|row| row.id)
                        {
                            anchor.push_str(&links.anchor("block", delimiter));
                        }
                        let path = match b.kind.as_str() {
                            "imageBlock" => Some(self.images[&hash(&b)?].clone()),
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
                        lines.push(&mut self.index, &b, &links, &anchor, path.as_deref());
                        if let Some(path) = path {
                            row["path"] = json!(path);
                        }
                        blocks.push(row);
                    }
                    self.index.push('\n');
                    let mut ink = vec![];
                    for (n, page) in sheets.into_iter().enumerate() {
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
    fn finish(mut self, input: FrozenNote) -> Result<File> {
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
        self.zip
            .write_all(self.index.trim_start_matches('\n').as_bytes())?;
        self.file("manifest.json")?;
        let mut manifest = json!({"formatVersion":1,"docId":input.note.id(),"title":input.title,"version":input.version,"unsyncedLocalEdits":false,"images":self.images,"missingAppearancePages":self.warnings});
        manifest["units"] = Value::Array(self.units);
        manifest["outline"] = Value::Array(self.outline);
        serde_json::to_writer(&mut self.zip, &manifest).map_err(error)?;
        let mut file = self.zip.finish().map_err(error)?;
        file.flush()?;
        file.into_inner()
            .map_err(|e| RenderError::Output(e.into_error()))
    }
}
