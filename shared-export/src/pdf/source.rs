//! Copy the graphics dependency graph only, never the source page tree.
use super::decode::combine;
use super::*;
use hayro_syntax::{
    Filter, Pdf,
    object::{
        Array, Dict as Src, MaybeRef, Name as Key, Null as SrcNull, Object, ObjectIdentifier as Id,
        Stream,
    },
    page::Page,
    xref::XRef,
};
use pdf_writer::{Null, Obj, Str};
use shared_core::appearance::{LayerDefaults, page_resources};

pub struct Form {
    pub id: Ref,
    pub missing: bool,
    pub links: Vec<Link>,
}
pub struct Link {
    pub regions: Vec<[f64; 4]>,
    pub target: Target,
}
pub enum Target {
    Url(String),
    Page(u32, Location),
}
#[derive(Clone, Copy)]
pub enum Location {
    Position(Option<f64>, Option<f64>),
    Rect(Point, Point),
}

struct Copier<'a, W: Write> {
    xref: &'a XRef,
    layers: LayerDefaults,
    map: HashMap<Id, Ref>,
    queue: Vec<Id>,
    out: &'a mut Output<W>,
}
impl<W: Write> Copier<'_, W> {
    fn reference(&mut self, id: Id) -> Ref {
        *self.map.entry(id).or_insert_with(|| {
            self.queue.push(id);
            self.out.alloc()
        })
    }
    fn copy(&mut self, value: MaybeRef<Object>, dst: Obj, depth: usize) -> Result<()> {
        if depth > 64 {
            return Err(RenderError::InvalidOriginal);
        }
        let value = match value {
            MaybeRef::Ref(r) => {
                dst.primitive(self.reference(r.into()));
                return Ok(());
            }
            MaybeRef::NotRef(v) => v,
        };
        match value {
            Object::Boolean(b) => dst.primitive(b),
            Object::Null(_) => dst.primitive(Null),
            Object::String(s) => dst.primitive(Str(s.as_bytes())),
            Object::Name(n) => dst.primitive(Name(n.as_ref())),
            Object::Number(n) => {
                let x = n.as_f64();
                if x == x as i32 as f64 {
                    dst.primitive(x as i32)
                } else if n.as_f32().is_finite() {
                    dst.primitive(n.as_f32())
                } else {
                    return Err(RenderError::InvalidOriginal);
                }
            }
            Object::Array(a) => {
                let mut arr = dst.array();
                for item in a.raw_iter() {
                    self.copy(item, arr.push(), depth + 1)?
                }
            }
            Object::Dict(d) => {
                if d.get::<Key>(b"Type").is_some_and(|k| {
                    matches!(
                        k.as_str(),
                        "Page" | "Pages" | "Catalog" | "Annot" | "Filespec" | "Action"
                    )
                }) {
                    dst.primitive(Null)
                } else {
                    self.entries(&d, &mut dst.dict(), depth, false)?
                }
            }
            Object::Stream(s) => dst.primitive(self.reference(s.obj_id())),
        }
        Ok(())
    }
    fn entries(&mut self, src: &Src, dst: &mut Dict, depth: usize, stream: bool) -> Result<()> {
        for (k, v) in src.entries() {
            if stream
                && matches!(
                    k.as_str(),
                    "Length" | "Filter" | "DecodeParms" | "F" | "DP" | "FFilter" | "FDecodeParms"
                )
            {
                continue;
            }
            // The exported catalog already carries the effective viewing state.
            if depth == 0
                && k.as_str() == "Usage"
                && src
                    .obj_id()
                    .is_some_and(|id| self.layers.conflicting_view(id))
                && let Some(usage) = src.get::<Src>(b"Usage")
            {
                let mut out = dst.insert(Name(b"Usage")).dict();
                for (key, value) in usage.entries() {
                    if key.as_str() != "View" {
                        self.copy(value, out.insert(Name(key.as_ref())), depth + 2)?;
                    }
                }
                continue;
            }
            // An inherited appearance receives its replacement Resources below.
            if stream && k.as_str() == "Resources" && src.get::<SrcNull>(b"Resources").is_some() {
                continue;
            }
            self.copy(v, dst.insert(Name(k.as_ref())), depth + 1)?
        }
        Ok(())
    }
    fn filters(&mut self, s: &Stream, d: &mut Dict) -> Result<()> {
        // raw_data already decrypted the bytes. Keep the other filters and their aligned parameters.
        let filters = s.filters();
        let crypt = filters.iter().any(|f| matches!(f, Filter::Crypt));
        for (key, short) in [
            (b"Filter".as_slice(), b"F".as_slice()),
            (b"DecodeParms", b"DP"),
        ] {
            // Accept inline-image shorthand only when the parser found a filter.
            // A regular stream's F may instead be a file specification.
            let source = if !filters.is_empty()
                && matches!(s.dict().get::<Object>(key), None | Some(Object::Null(_)))
            {
                short
            } else {
                key
            };
            if let Some(v) = s.dict().get_raw::<Object>(source) {
                if !crypt {
                    self.copy(v, d.insert(Name(key)), 0)?
                } else if let Some(a) = s.dict().get::<Array>(source) {
                    let mut pairs = a
                        .raw_iter()
                        .zip(filters.iter())
                        .filter(|(_, f)| !matches!(f, Filter::Crypt))
                        .peekable();
                    if pairs.peek().is_some() {
                        let mut dest = d.insert(Name(key)).array();
                        for (item, _) in pairs {
                            self.copy(item, dest.push(), 0)?
                        }
                    }
                }
            }
        }
        Ok(())
    }
    fn drain(&mut self) -> Result<()> {
        while let Some(id) = self.queue.pop() {
            let r = self.map[&id];
            let mut c = Chunk::new();
            match self.xref.get::<Object>(id) {
                Some(Object::Stream(s)) => {
                    let raw = s.raw_data();
                    let mut dst = c.stream(r, &raw);
                    self.entries(s.dict(), &mut dst, 0, true)?;
                    self.filters(&s, &mut dst)?
                }
                Some(v) => self.copy(MaybeRef::NotRef(v), c.indirect(r), 0)?,
                None => c.indirect(r).primitive(Null),
            }
            self.out.put(c)?
        }
        Ok(())
    }
    fn page(&mut self, page: &Page, bbox: [f64; 4]) -> Result<Form> {
        let raw = page.raw();
        let streams = match raw.get::<Object>(b"Contents") {
            Some(Object::Stream(s)) => vec![s],
            Some(Object::Array(a)) => {
                let mut streams = Vec::new();
                for entry in a.raw_iter() {
                    match entry {
                        MaybeRef::Ref(r) => match self.xref.get::<Object>(r.into()) {
                            Some(Object::Stream(s)) => streams.push(s),
                            None | Some(Object::Null(_)) => continue,
                            _ => return Err(RenderError::InvalidOriginal),
                        },
                        MaybeRef::NotRef(Object::Null(_)) => continue,
                        _ => return Err(RenderError::InvalidOriginal),
                    }
                }
                streams
            }
            None | Some(Object::Null(_)) => vec![],
            _ => return Err(RenderError::InvalidOriginal),
        };
        let bytes = if let [s] = streams.as_slice() {
            s.raw_data()
        } else {
            combine(&streams)?.into()
        };
        let saved = self.layers.saved_appearances(page);
        let resources =
            page_resources(raw).and_then(|(node, _)| node.get_raw::<Object>(b"Resources"));
        let resources = match resources {
            Some(MaybeRef::Ref(id)) => Some(self.reference(id.into())),
            Some(value) => {
                let r = self.out.alloc();
                let mut c = Chunk::new();
                self.copy(value, c.indirect(r), 0)?;
                self.out.put(c)?;
                Some(r)
            }
            None => None,
        };
        let mut id = self.out.alloc();
        let mut c = Chunk::new();
        {
            let mut d = c.stream(id, &bytes);
            d.pair(Name(b"Type"), Name(b"XObject"))
                .pair(Name(b"Subtype"), Name(b"Form"));
            d.insert(Name(b"BBox"))
                .array()
                .items(bbox.map(|v| v as f32));
            if let [s] = streams.as_slice() {
                self.filters(s, &mut d)?
            } else {
                d.pair(Name(b"Filter"), Name(b"FlateDecode"));
            }
            if let Some(r) = resources {
                d.pair(Name(b"Resources"), r);
            }
            if saved.paints.is_empty()
                && let Some(v) = raw.get_raw::<Object>(b"Group")
            {
                self.copy(v, d.insert(Name(b"Group")), 0)?
            }
        }
        self.out.put(c)?;
        if !saved.paints.is_empty() {
            // A normal appearance without resources inherits this page's dictionary.
            // The same appearance may be used on pages with different resources.
            let mut content = pdf_writer::Content::new();
            content.save_state().x_object(Name(b"Page")).restore_state();
            let mut forms = vec![];
            for paint in saved.paints {
                let stream = self
                    .xref
                    .get::<Stream>(paint.id)
                    .ok_or(RenderError::InvalidOriginal)?;
                let r = if let Some(res) = resources
                    && (!stream.dict().contains_key(b"Resources")
                        || stream.dict().get::<SrcNull>(b"Resources").is_some())
                {
                    let r = self.out.alloc();
                    let mut c = Chunk::new();
                    {
                        let data = stream.raw_data();
                        let mut appearance = c.stream(r, &data);
                        self.entries(stream.dict(), &mut appearance, 0, true)?;
                        self.filters(&stream, &mut appearance)?;
                        appearance.pair(Name(b"Resources"), res);
                    }
                    self.out.put(c)?;
                    r
                } else {
                    self.reference(paint.id)
                };
                let name = format!("A{}", forms.len());
                content
                    .save_state()
                    .transform(paint.transform.map(|v| v as f32))
                    .x_object(Name(name.as_bytes()))
                    .restore_state();
                forms.push((name, r));
            }
            let background = id;
            id = self.out.alloc();
            let mut c = Chunk::new();
            {
                let data = content.finish();
                let mut form = c.stream(id, &data);
                form.pair(Name(b"Type"), Name(b"XObject"))
                    .pair(Name(b"Subtype"), Name(b"Form"));
                form.insert(Name(b"BBox"))
                    .array()
                    .items(bbox.map(|v| v as f32));
                if let Some(v) = raw.get_raw::<Object>(b"Group") {
                    self.copy(v, form.insert(Name(b"Group")), 0)?;
                }
                let mut res = form.insert(Name(b"Resources")).dict();
                let mut objects = res.insert(Name(b"XObject")).dict();
                objects.pair(Name(b"Page"), background);
                for (name, r) in forms {
                    objects.pair(Name(name.as_bytes()), r);
                }
            }
            self.out.put(c)?;
        }
        self.drain()?;
        Ok(Form {
            id,
            missing: saved.missing,
            links: vec![],
        })
    }
}
pub fn import(
    out: &mut Output<impl Write>,
    pdf: &Pdf,
    indices: impl IntoIterator<Item = u32>,
) -> Result<HashMap<u32, Form>> {
    let mut copier = Copier {
        xref: pdf.xref(),
        layers: LayerDefaults::new(pdf),
        map: HashMap::new(),
        queue: vec![],
        out,
    };
    let base = pdf
        .xref()
        .get::<Src>(pdf.xref().root_id())
        .and_then(|root| root.get::<Src>(b"URI"))
        .and_then(|d| d.get::<hayro_syntax::object::String>(b"Base"))
        .and_then(|s| url::Url::parse(std::str::from_utf8(s.as_bytes()).ok()?).ok());
    let mut result = HashMap::new();
    let pages = pdf.pages();
    let ids = pages
        .iter()
        .enumerate()
        .filter_map(|(i, p)| Some((p.raw().obj_id()?, i as u32)))
        .collect();
    for i in indices {
        let p = pages.get(i as usize).ok_or(RenderError::InvalidOriginal)?;
        let b = p.intersected_crop_box();
        let mut form = copier.page(p, [b.x0, b.y0, b.x1, b.y1])?;
        if let Some(a) = p.raw().get::<Array>(b"Annots") {
            form.links = a
                .filter_iter::<Src>()
                .filter(|a| copier.layers.visible(a, pdf.xref()))
                .filter_map(|a| link(&a, &ids, pdf.xref(), base.as_ref()))
                .collect()
        }
        result.insert(i, form);
    }
    for (id, on) in copier.layers.groups() {
        if let Some(&r) = copier.map.get(&id) {
            copier.out.layers.push((r, on));
        }
    }
    Ok(result)
}

fn resolve<'a>(item: MaybeRef<Object<'a>>, xref: &'a XRef) -> Option<Object<'a>> {
    match item {
        MaybeRef::NotRef(v) => Some(v),
        MaybeRef::Ref(id) => xref.get::<Object>(id.into()),
    }
}
fn named<'a>(xref: &'a XRef, key: &[u8]) -> Option<Object<'a>> {
    let root = xref.get::<Src>(xref.root_id())?;
    let mut tree = root.get::<Src>(b"Names")?.get::<Src>(b"Dests")?;
    for _ in 0..64 {
        if let Some(a) = tree.get::<Array>(b"Names") {
            let mut it = a.raw_iter();
            while let Some(Object::String(s)) = it.next().and_then(|v| resolve(v, xref)) {
                let v = it.next()?;
                if s.as_bytes() == key {
                    return resolve(v, xref);
                }
            }
            return None;
        }
        tree = tree.get::<Array>(b"Kids")?.filter_iter::<Src>().find(|d| {
            let Some(limits) = d.get::<Array>(b"Limits") else {
                return false;
            };
            let mut it = limits.iter::<hayro_syntax::object::String>();
            it.next().is_some_and(|s| s.as_bytes() <= key)
                && it.next().is_some_and(|s| key <= s.as_bytes())
        })?;
    }
    None
}
// Preserve gaps between lines without depending on the vertex order used by the producer.
fn regions(a: &Src, rect: [f64; 4]) -> Vec<[f64; 4]> {
    let Some(quads) = a.get::<Array>(b"QuadPoints") else {
        return vec![rect];
    };
    let [x, y, r, t] = rect;
    let mut points = quads.iter::<f64>();
    let mut result = Vec::new();
    while let Some(first) = points.next() {
        let Some(second) = points.next() else {
            return vec![rect];
        };
        let (mut left, mut bottom, mut right, mut top) = (first, second, first, second);
        for _ in 1..4 {
            let (Some(u), Some(v)) = (points.next(), points.next()) else {
                return vec![rect];
            };
            left = left.min(u);
            right = right.max(u);
            bottom = bottom.min(v);
            top = top.max(v);
        }
        let area = [
            left.max(x.min(r)),
            bottom.max(y.min(t)),
            right.min(x.max(r)),
            top.min(y.max(t)),
        ];
        if area[0] < area[2] && area[1] < area[3] {
            result.push(area);
        }
    }
    if result.is_empty() {
        result.push(rect);
    }
    result
}
fn link(a: &Src, ids: &HashMap<Id, u32>, xref: &XRef, base: Option<&url::Url>) -> Option<Link> {
    if a.get::<Key>(b"Subtype")?.as_str() != "Link" || a.get::<i32>(b"F").unwrap_or(0) & 35 != 0 {
        return None;
    }
    let rect = a
        .get::<Array>(b"Rect")?
        .iter::<f64>()
        .take(4)
        .collect::<Vec<_>>()
        .try_into()
        .ok()?;
    let mut dest = if let Some(d) = a
        .get::<Object>(b"Dest")
        .filter(|v| !matches!(v, Object::Null(_)))
    {
        d
    } else {
        let action = a.get::<Src>(b"A")?;
        match action.get::<Key>(b"S")?.as_str() {
            "URI" => {
                let s = action.get::<hayro_syntax::object::String>(b"URI")?;
                let url = std::str::from_utf8(s.as_bytes()).ok()?;
                let url = url::Url::options().base_url(base).parse(url).ok()?;
                if !matches!(url.scheme(), "http" | "https") || !url.has_host() {
                    return None;
                }
                return Some(Link {
                    regions: regions(a, rect),
                    target: Target::Url(url.into()),
                });
            }
            "GoTo" => action.get::<Object>(b"D")?,
            _ => return None,
        }
    };
    dest = match dest {
        Object::String(s) => named(xref, s.as_bytes())?,
        Object::Name(n) => xref
            .get::<Src>(xref.root_id())?
            .get::<Src>(b"Dests")?
            .get::<Object>(n.as_ref())?,
        v => v,
    };
    if let Object::Dict(d) = dest {
        dest = d.get::<Object>(b"D")?
    }
    let Object::Array(arr) = dest else {
        return None;
    };
    // Resolving a same-page reference recursively would trip the parser's cycle guard.
    let mut it = arr.raw_iter();
    let MaybeRef::Ref(page) = it.next()? else {
        return None;
    };
    let i = *ids.get(&page.into())?;
    let Object::Name(mode) = resolve(it.next()?, xref)? else {
        return None;
    };
    let mut number = || match resolve(it.next()?, xref)? {
        Object::Number(n) => Some(n.as_f64()),
        _ => None,
    };
    let point = match mode.as_str() {
        "XYZ" => Location::Position(number(), number()),
        "FitH" | "FitBH" => Location::Position(None, number()),
        "FitV" | "FitBV" => Location::Position(number(), None),
        "FitR" => Location::Rect([number()?, number()?], [number()?, number()?]),
        _ => Location::Position(None, None),
    };
    Some(Link {
        regions: regions(a, rect),
        target: Target::Page(i, point),
    })
}
