use super::*;
use pdf_writer::Content;
use shared_core::{Pattern, drawing::Command};
use std::collections::{BTreeMap, BTreeSet};

#[derive(Clone, Copy)]
pub struct Matrix(pub [f64; 6]);
impl Matrix {
    pub fn from(map: impl Fn(Point) -> Point) -> Self {
        let [e, f] = map([0., 0.]);
        let [a, b] = map([1., 0.]);
        let [c, d] = map([0., 1.]);
        Self([a - e, b - f, c - e, d - f, e, f])
    }
    pub fn map(self, [x, y]: Point) -> Point {
        let [a, b, c, d, e, f] = self.0;
        [a * x + c * y + e, b * x + d * y + f]
    }
    fn pdf(self) -> [f32; 6] {
        self.0.map(|x| x as f32)
    }
}

pub struct Sheet {
    content: Content,
    height: f32,
    objects: BTreeSet<Ref>,
    alpha: BTreeSet<u8>,
    uses_multiply: bool,
    patterns: BTreeMap<String, PatternData>,
    pub links: Vec<([f64; 4], Destination)>,
}
#[derive(Clone, Copy)]
pub enum Destination {
    Uri(Ref),
    Internal(Anchor),
    Rect(Ref, [f32; 4]),
    Forward(Ref),
}
impl Destination {
    pub fn uri(out: &mut Output<impl Write>, url: &str) -> Result<Self> {
        let id = out.alloc();
        out.dict(id, |action| {
            action
                .pair(Name(b"S"), Name(b"URI"))
                .pair(Name(b"URI"), pdf_writer::Str(url.as_bytes()));
        })?;
        Ok(Self::Uri(id))
    }
}
fn rgb(color: u32) -> [f32; 3] {
    let [_, r, g, b] = color.to_be_bytes();
    [r, g, b].map(|x| x as f32 / 255.)
}
impl Sheet {
    pub fn new() -> Self {
        Self {
            content: Content::new(),
            height: 0.,
            objects: BTreeSet::new(),
            alpha: BTreeSet::new(),
            uses_multiply: false,
            patterns: BTreeMap::new(),
            links: vec![],
        }
    }
    pub fn place(&mut self, id: Ref, matrix: Matrix) {
        self.objects.insert(id);
        self.content
            .save_state()
            .transform(matrix.pdf())
            .x_object(Name(format!("X{}", id.get()).as_bytes()))
            .restore_state();
    }
    pub fn background(
        &mut self,
        out: &mut Output<impl Write>,
        form: &source::Form,
        matrix: Matrix,
        size: Point,
        resolve: impl Fn(u32, source::Location) -> Option<Destination>,
    ) -> Result<()> {
        self.place(form.id, matrix);
        for link in &form.links {
            let mut areas = link
                .regions
                .iter()
                .filter_map(|&[x, y, r, t]| {
                    let [a, b] = matrix.map([x, y]);
                    let [c, d] = matrix.map([r, t]);
                    let rect = [
                        a.min(c).max(0.),
                        b.min(d).max(0.),
                        a.max(c).min(size[0]),
                        b.max(d).min(size[1]),
                    ];
                    (rect[0] < rect[2] && rect[1] < rect[3]).then_some(rect)
                })
                .peekable();
            if areas.peek().is_none() {
                continue;
            }
            // All fragments share one action, even for a long original URL.
            let target = match &link.target {
                source::Target::Url(url) => Destination::uri(out, url)?,
                source::Target::Page(i, p) => {
                    let Some(dest) = resolve(*i, *p) else {
                        continue;
                    };
                    dest
                }
            };
            self.links.extend(areas.map(|area| (area, target)));
        }
        Ok(())
    }
    fn color(&mut self, color: u32) {
        let [r, g, b] = rgb(color);
        let alpha = (color >> 24) as u8;
        self.alpha.insert(alpha);
        self.content
            .set_parameters(Name(format!("A{alpha}").as_bytes()))
            .set_fill_rgb(r, g, b)
            .set_stroke_rgb(r, g, b);
    }
    pub fn paint(&mut self, cmd: Command, m: Matrix) {
        use Command::*;
        match cmd {
            Clip { width, height } => {
                self.height = height as f32;
                self.content
                    .save_state()
                    .transform(m.pdf())
                    .rect(0., 0., width as f32, height as f32)
                    .clip_nonzero()
                    .end_path();
            }
            Original(_) => (),
            Background(color) => {
                self.color(color);
                self.content.rect(0., 0., 1., self.height).fill_nonzero();
            }
            Tile {
                pattern,
                color,
                step,
                origin,
            } => {
                if origin[1] >= self.height as f64 {
                    return;
                }
                let top = drawing::tile_top(pattern, origin[1]) as f32;
                let name = format!("T{}", self.patterns.len());
                let [w, h] = step.map(|v| v as f32);
                let [r, g, b] = rgb(color);
                let mut tile = Content::new();
                tile.set_line_width(drawing::RULE_WIDTH as f32)
                    .set_stroke_rgb(r, g, b);
                if pattern == Pattern::Dotted {
                    tile.set_line_cap(pdf_writer::types::LineCapStyle::RoundCap)
                        .set_line_width((drawing::DOT_RADIUS * 2.) as f32)
                        .move_to(w / 2., h / 2.)
                        .line_to(w / 2., h / 2.)
                        .stroke();
                } else {
                    tile.move_to(0., h / 2.).line_to(w, h / 2.);
                    if pattern == Pattern::Grid {
                        tile.move_to(w / 2., 0.).line_to(w / 2., h);
                    }
                    tile.stroke();
                }
                let mat = Matrix::from(|[x, y]| {
                    m.map([origin[0] + x - step[0] / 2., origin[1] + y - step[1] / 2.])
                });
                self.patterns.insert(
                    name.clone(),
                    PatternData {
                        bytes: tile.finish(),
                        w,
                        h,
                        mat,
                    },
                );
                self.color(color);
                self.content
                    .set_fill_color_space(Name(b"Pattern"))
                    .set_fill_pattern([], Name(name.as_bytes()))
                    .rect(0., top, 1., self.height - top)
                    .fill_nonzero();
            }
            Rule {
                from: [x, y],
                to: [u, v],
                color,
            } => {
                self.color(color);
                self.content
                    .set_line_width(drawing::RULE_WIDTH as f32)
                    .move_to(x as f32, y as f32)
                    .line_to(u as f32, v as f32)
                    .stroke();
            }
            BeginInk(c, multiply) => {
                self.content.save_state();
                self.color(c);
                if multiply {
                    self.uses_multiply = true;
                    self.content.set_parameters(Name(b"Multiply"));
                }
            }
            Move([x, y]) => {
                self.content.move_to(x as f32, y as f32);
            }
            Line([x, y]) => {
                self.content.line_to(x as f32, y as f32);
            }
            Cubic([a, b], [c, d], [x, y]) => {
                self.content
                    .cubic_to(a as f32, b as f32, c as f32, d as f32, x as f32, y as f32);
            }
            Close => {
                self.content.close_path();
            }
            Fill => {
                self.content.fill_nonzero().restore_state();
            }
            Restore => {
                self.content.restore_state();
            }
        }
    }
    pub fn write(
        self,
        out: &mut Output<impl Write>,
        parent: Ref,
        page: Ref,
        [w, h]: Point,
    ) -> Result<()> {
        let id = out.alloc();
        let mut c = Chunk::new();
        c.stream(id, &file::compress(&self.content.finish())?)
            .pair(Name(b"Filter"), Name(b"FlateDecode"));
        out.put(c)?;
        let mut patterns = vec![];
        for (name, p) in self.patterns {
            let r = out.alloc();
            let mut c = Chunk::new();
            {
                let mut d = c.stream(r, &p.bytes);
                d.pair(Name(b"Type"), Name(b"Pattern"))
                    .pair(Name(b"PatternType"), 1)
                    .pair(Name(b"PaintType"), 1)
                    .pair(Name(b"TilingType"), 1)
                    .pair(Name(b"XStep"), p.w)
                    .pair(Name(b"YStep"), p.h);
                d.insert(Name(b"BBox")).array().items([0., 0., p.w, p.h]);
                d.insert(Name(b"Matrix")).array().items(p.mat.pdf());
                d.insert(Name(b"Resources")).dict();
            }
            out.put(c)?;
            patterns.push((name, r));
        }
        let mut links = vec![];
        for (rect, dest) in self.links {
            let r = out.alloc();
            out.dict(r, |d| {
                d.pair(Name(b"Type"), Name(b"Annot"))
                    .pair(Name(b"Subtype"), Name(b"Link"));
                d.insert(Name(b"Rect"))
                    .array()
                    .items(rect.map(|x| x as f32));
                d.insert(Name(b"Border")).array().items([0, 0, 0]);
                match dest {
                    Destination::Uri(action) => {
                        d.pair(Name(b"A"), action);
                    }
                    Destination::Internal(a) => a.write(d),
                    Destination::Rect(id, rect) => {
                        d.insert(Name(b"Dest"))
                            .array()
                            .item(id)
                            .item(Name(b"FitR"))
                            .items(rect);
                    }
                    Destination::Forward(id) => {
                        d.pair(Name(b"Dest"), id);
                    }
                }
            })?;
            links.push(r);
        }
        out.dict(page, |d| {
            d.pair(Name(b"Type"), Name(b"Page"))
                .pair(Name(b"Parent"), parent)
                .pair(Name(b"Rotate"), 0)
                .pair(Name(b"Contents"), id);
            d.insert(Name(b"MediaBox"))
                .array()
                .items([0., 0., w as f32, h as f32]);
            if !links.is_empty() {
                d.insert(Name(b"Annots")).array().items(links);
            }
            let mut res = d.insert(Name(b"Resources")).dict();
            let mut x = res.insert(Name(b"XObject")).dict();
            for r in self.objects {
                x.pair(Name(format!("X{}", r.get()).as_bytes()), r);
            }
            drop(x);
            let mut gs = res.insert(Name(b"ExtGState")).dict();
            for a in self.alpha {
                let f = a as f32 / 255.;
                gs.insert(Name(format!("A{a}").as_bytes()))
                    .dict()
                    .pair(Name(b"ca"), f)
                    .pair(Name(b"CA"), f);
            }
            if self.uses_multiply {
                gs.insert(Name(b"Multiply"))
                    .dict()
                    .pair(Name(b"BM"), Name(b"Multiply"));
            }
            drop(gs);
            if !patterns.is_empty() {
                let mut p = res.insert(Name(b"Pattern")).dict();
                for (name, r) in patterns {
                    p.pair(Name(name.as_bytes()), r);
                }
            }
        })
    }
}
struct PatternData {
    bytes: pdf_writer::Buf,
    w: f32,
    h: f32,
    mat: Matrix,
}
