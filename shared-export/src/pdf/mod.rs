//! Assemble a fresh document, importing each pinned source once. Page references
//! are reserved before rendering so source links survive reordering and duplication.
mod decode;
mod file;
mod layout;
mod outline;
mod picture;
mod sheet;
mod source;

use crate::{Error as RenderError, Result, error as fail, projection};
use file::Output;
use hayro_syntax::Pdf;
use pdf_writer::{Chunk, Dict, Name, Ref, TextStr};
use shared_core::{
    AssetHash, ExportUnit, ExportView, Page, PageKind, Uuid,
    drawing::{self, Frame, Point},
    markdown::Section,
};

use sheet::{Matrix, Sheet};
use std::{
    collections::{BTreeMap, BTreeSet, HashMap, HashSet},
    io::Write,
    sync::Weak,
};

#[derive(Clone, Copy)]
struct Anchor(Ref, Point);
impl Anchor {
    fn write(self, d: &mut Dict) {
        self.destination(d.insert(Name(b"Dest")))
    }
    fn destination(self, obj: pdf_writer::Obj) {
        obj.array()
            .item(self.0)
            .item(Name(b"XYZ"))
            .items(self.1.map(|x| x as f32))
            .item(pdf_writer::Null);
    }
}
pub struct Book<W: Write> {
    out: Output<W>,
    parent: Ref,
    pages: Vec<Ref>,
    nav: outline::Navigation,
    paper: Point,
    originals: HashMap<String, HashMap<u32, source::Form>>,
    first: HashMap<String, HashMap<u32, (Ref, Matrix, Point)>>,
    reserved: HashMap<Uuid, Ref>,
    pictures: HashMap<AssetHash, picture::Picture>,
    targets: HashMap<String, Option<Ref>>,
}
pub type Inputs = BTreeMap<String, BTreeSet<u32>>;
impl<W: Write> Book<W> {
    pub fn new(
        view: &ExportView,
        targets: HashSet<String>,
        writer: W,
        alive: Weak<()>,
    ) -> Result<(Self, Inputs)> {
        let mut out = Output::new(writer, alive)?;
        let mut width = None;
        let mut inputs = Inputs::new();
        let targets = targets.into_iter().map(|key| (key, None)).collect();
        let mut reserved = HashMap::new();
        let mut first = HashMap::<_, HashMap<_, _>>::new();
        for unit in &view.units {
            if let ExportUnit::Page(p, _) = unit {
                let PageKind::Pdf(src) = &p.kind else {
                    continue;
                };
                let frame = Frame::pdf(p, 0.);
                width.get_or_insert(frame.size()[0]);
                let hash = src.hash().to_owned();
                let i = src.page_index;
                inputs.entry(hash.clone()).or_default().insert(i);
                let id = out.alloc();
                reserved.insert(p.unit_id, id);
                first.entry(hash).or_default().entry(i).or_insert_with(|| {
                    (
                        id,
                        Matrix::from(|p| frame.source_point(src, p)),
                        frame.size(),
                    )
                });
            }
        }
        let w = width.unwrap_or(210. * 72. / 25.4);
        let paper = [w, w * view.default_canvas.height()];
        let parent = out.alloc();
        let mut pages = Vec::new();
        if view.units.is_empty() {
            let id = out.alloc();
            Sheet::new().write(&mut out, parent, id, paper)?;
            pages.push(id);
        }
        Ok((
            Self {
                out,
                parent,
                pages,
                nav: Default::default(),
                paper,
                originals: HashMap::new(),
                first,
                targets,
                reserved,
                pictures: HashMap::new(),
            },
            inputs,
        ))
    }
    pub fn import(&mut self, hash: String, pdf: &Pdf, indices: BTreeSet<u32>) -> Result<()> {
        self.originals
            .insert(hash, source::import(&mut self.out, pdf, indices)?);
        Ok(())
    }
    pub fn picture(&mut self, hash: AssetHash, bytes: &[u8]) -> Result<()> {
        self.pictures
            .insert(hash, picture::embed(&mut self.out, bytes)?);
        Ok(())
    }
    pub fn prepare(&self, section: &Section, sheets: &[Page]) -> Result<(Point, Vec<u8>)> {
        let reflow = !sheets.iter().any(|p| p.visible_strokes().next().is_some());
        // Very small slides still need room for a line, code padding and the table grid.
        // Lay out at a larger scale and fit back to the exact page when painting.
        let [w, h] = self.paper;
        let factor = 1.0_f64.max(360. / w).max(180. / h);
        let size = if reflow {
            [w * factor, h * factor]
        } else {
            [595., 842.]
        };
        let data = layout::request(&section.blocks, &self.pictures, &self.targets, size, reflow)?;
        Ok((size, data))
    }
    pub fn page(&mut self, p: &Page, paper: Option<shared_core::Paper>) -> Result<()> {
        let frame = Frame::pdf(p, self.paper[0]);
        let size = frame.size();
        let id = self
            .reserved
            .remove(&p.unit_id)
            .unwrap_or_else(|| self.out.alloc());
        let mut sheet = Sheet::new();
        let top = Anchor(id, [0., size[1]]);
        if let PageKind::Pdf(src) = &p.kind {
            let form = &self.originals[src.hash()][&src.page_index];
            let m = Matrix::from(|p| frame.source_point(src, p));
            sheet.background(&mut self.out, form, m, size, |i, point| {
                let &(id, t, s) = self.first[src.hash()].get(&i)?;
                Some(match point {
                    source::Location::Position(x, y) => {
                        let [a, b, c, d, _, _] = t.0;
                        let [mut left, mut top] =
                            t.map([x.unwrap_or_default(), y.unwrap_or_default()]);
                        // Missing axes refer to the reading edge after rotation.
                        if (x.is_none() && a != 0.) || (y.is_none() && c != 0.) {
                            left = 0.;
                        }
                        if (x.is_none() && b != 0.) || (y.is_none() && d != 0.) {
                            top = s[1];
                        }
                        sheet::Destination::Internal(Anchor(
                            id,
                            [left.clamp(0., s[0]), top.clamp(0., s[1])],
                        ))
                    }
                    source::Location::Rect(a, b) => {
                        let [x, y] = t.map(a);
                        let [u, v] = t.map(b);
                        sheet::Destination::Rect(
                            id,
                            [x.min(u), y.min(v), x.max(u), y.max(v)].map(|v| v as f32),
                        )
                    }
                })
            })?;
            if form.missing {
                self.nav.warnings.push((self.pages.len() + 1, top));
            }
        }
        let m = Matrix::from(|p| frame.map(p));
        drawing::draw(p, paper, |cmd| sheet.paint(cmd, m));
        self.nav.units.insert(p.unit_id, (top, Some(m)));
        self.pages.push(id);
        sheet.write(&mut self.out, self.parent, id, size)
    }
    pub fn chapter(
        &mut self,
        section: Section,
        sheets: Vec<Page>,
        size: Point,
        (meta, bytes): (Vec<u8>, Vec<u8>),
    ) -> Result<()> {
        let pos: layout::Positions = serde_json::from_slice(&meta).map_err(fail)?;
        let pdf = Pdf::new(bytes).map_err(fail)?;
        let n = pdf.pages().len();
        if n == 0 || pos.anchors.len() != section.blocks.len() {
            return Err(fail("incomplete chapter"));
        }
        let [w, h] = size;
        let scale = (self.paper[0] / w).min(self.paper[1] / h);
        let dx = (self.paper[0] - scale * w) / 2.;
        let dy = (self.paper[1] - scale * h) / 2.;
        let m = Matrix([scale, 0., 0., scale, dx, dy]);
        let forms = source::import(&mut self.out, &pdf, 0..n as u32)?;
        drop(pdf);
        let ids: Vec<_> = (0..n).map(|_| self.out.alloc()).collect();
        self.nav
            .units
            .insert(section.id, (Anchor(ids[0], [0., self.paper[1]]), None));
        let mut headings = pos.headings.into_iter();
        for (b, (page, x, y)) in section.blocks.iter().zip(pos.anchors) {
            let anchor = Anchor(
                *ids.get(page).ok_or_else(|| fail("bad block position"))?,
                m.map([x, h - y]),
            );
            if let Some(id) = b.id {
                self.nav.blocks.insert((section.id, id), anchor);
            }
            if let Some(level) = b.style["level"].as_u64() {
                self.nav.headings.push((
                    level,
                    headings.next().ok_or_else(|| fail("missing heading"))?,
                    anchor,
                    b.id,
                ));
            }
        }
        let mut links = pos.links.into_iter().peekable();
        let mut pictures = pos.pictures.into_iter().peekable();
        for i in 0..n.max(sheets.len()) {
            let ink = sheets
                .get(i)
                .filter(|p| p.visible_strokes().next().is_some());
            if i >= n && ink.is_none() {
                continue;
            }
            let id = ids.get(i).copied().unwrap_or_else(|| self.out.alloc());
            let mut sheet = Sheet::new();
            if let Some(form) = forms.get(&(i as u32)) {
                sheet.background(&mut self.out, form, m, self.paper, |_, _| None)?;
            }
            while let Some((_, target, x, y, width, height)) = links.next_if(|p| p.0 == i) {
                let dest = if let Some(slot) = self.targets.get_mut(&target) {
                    sheet::Destination::Forward(*slot.get_or_insert_with(|| self.out.alloc()))
                } else if shared_core::is_external_link(&target) {
                    sheet::Destination::uri(&mut self.out, &target)?
                } else {
                    continue;
                };
                let [l, b] = m.map([x, h - y - height]);
                let [r, t] = m.map([x + width, h - y]);
                sheet.links.push(([l, b, r, t], dest));
            }
            while let Some((j, _, x, y, bw, bh)) = pictures.next_if(|p| p.1 == i) {
                let b = section
                    .blocks
                    .get(j)
                    .ok_or_else(|| fail("bad picture position"))?;
                if let Some((height, _)) = b.ink_layout {
                    let t = Matrix::from(|[u, v]| m.map([x + u * bw, h - y - v * bh / height]));
                    drawing::draw_block(b, |cmd| sheet.paint(cmd, t));
                } else {
                    let hash = projection::hash(b)?;
                    sheet.place(
                        self.pictures[&hash].id,
                        Matrix::from(|[u, v]| m.map([x + u * bw, h - y - bh + v * bh])),
                    );
                }
            }
            if let Some(p) = ink {
                let frame = Frame::pdf(p, w);
                let t = Matrix::from(|p| m.map(frame.map(p)));
                drawing::draw(p, None, |cmd| sheet.paint(cmd, t));
            }
            self.pages.push(id);
            sheet.write(&mut self.out, self.parent, id, self.paper)?;
        }
        if pictures.next().is_some() {
            return Err(fail("misplaced chapter picture"));
        }
        Ok(())
    }
    pub fn finish(mut self, title: &str, bookmarks: Vec<shared_core::Bookmark>) -> Result<W> {
        if self.pages.is_empty() {
            return Err(fail("no visible pages"));
        }
        self.out.dict(self.parent, |d| {
            d.pair(Name(b"Type"), Name(b"Pages"))
                .pair(Name(b"Count"), self.pages.len() as i32);
            d.insert(Name(b"Kids")).array().items(self.pages);
        })?;
        // Forward links may point into later chapters whose page numbers were not yet known.
        for (key, anchor) in self
            .nav
            .units
            .iter()
            .map(|(id, (a, _))| (format!("#unit:{id}"), a))
            .chain(
                self.nav
                    .blocks
                    .iter()
                    .map(|((_, id), a)| (format!("#block:{id}"), a)),
            )
        {
            if let Some(Some(r)) = self.targets.remove(&key) {
                let mut c = Chunk::new();
                anchor.destination(c.indirect(r));
                self.out.put(c)?;
            }
        }
        let outlines = self.nav.write(&mut self.out, bookmarks)?;
        let root = self.out.alloc();
        let layers = std::mem::take(&mut self.out.layers);
        self.out.dict(root, |d| {
            if !layers.is_empty() {
                let mut props = d.insert(Name(b"OCProperties")).dict();
                props
                    .insert(Name(b"OCGs"))
                    .array()
                    .items(layers.iter().map(|&(r, _)| r));
                let mut default = props.insert(Name(b"D")).dict();
                default.pair(Name(b"BaseState"), Name(b"ON"));
                default
                    .insert(Name(b"OFF"))
                    .array()
                    .items(layers.iter().filter_map(|&(r, on)| (!on).then_some(r)));
            }
            d.pair(Name(b"Type"), Name(b"Catalog"))
                .pair(Name(b"Pages"), self.parent);
            if let Some(r) = outlines {
                d.pair(Name(b"Outlines"), r)
                    .pair(Name(b"PageMode"), Name(b"UseOutlines"));
            }
        })?;
        self.out.finish(root, title)
    }
}
