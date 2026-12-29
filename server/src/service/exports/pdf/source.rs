//! Copy the graphics dependency graph only, never the source page tree.
use super::*;
use flate2::{Compression, read::ZlibDecoder, write::ZlibEncoder};
use hayro_syntax::{
    Filter, Pdf,
    object::{Array, Dict as Src, MaybeRef, Name as Key, Object, ObjectIdentifier as Id, Stream},
    page::Page,
    xref::XRef,
};
use pdf_writer::{Null, Obj, Str};
use std::io::{Read, Write};

pub struct Form {
    pub id: Ref,
    pub appearances: Vec<(Ref, [f64; 6])>,
    pub missing: bool,
    pub links: Vec<Link>,
}
pub struct Link {
    pub rect: [f64; 4],
    pub target: Target,
}
pub enum Target {
    Url(String),
    Page(u32, Option<Point>),
}

struct Copier<'a> {
    xref: &'a XRef,
    map: HashMap<Id, Ref>,
    queue: Vec<Id>,
    out: &'a mut Output,
}
impl Copier<'_> {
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
            if matches!(
                k.as_str(),
                "Metadata"
                    | "PieceInfo"
                    | "AF"
                    | "AA"
                    | "OpenAction"
                    | "JS"
                    | "JavaScript"
                    | "EmbeddedFiles"
                    | "RichMediaContent"
                    | "PresSteps"
            ) || stream
                && matches!(
                    k.as_str(),
                    "Length" | "Filter" | "DecodeParms" | "F" | "FFilter" | "FDecodeParms"
                )
            {
                continue;
            }
            self.copy(v, dst.insert(Name(k.as_ref())), depth + 1)?
        }
        Ok(())
    }
    fn filters(&mut self, s: &Stream, d: &mut Dict) -> Result<()> {
        // raw_data already decrypted the bytes. Keep the other filters and their aligned parameters.
        let crypt = s.filters().iter().any(|f| matches!(f, Filter::Crypt));
        for key in [b"Filter".as_slice(), b"DecodeParms"] {
            if let Some(v) = s.dict().get_raw::<Object>(key) {
                if !crypt {
                    self.copy(v, d.insert(Name(key)), 0)?
                } else if let Some(a) = s.dict().get::<Array>(key) {
                    let mut pairs = a
                        .raw_iter()
                        .zip(s.filters())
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
        let id = self.out.alloc();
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
            let mut node = raw.clone();
            for _ in 0..128 {
                if let Some(v) = node.get_raw::<Object>(b"Resources") {
                    self.copy(v, d.insert(Name(b"Resources")), 0)?;
                    break;
                }
                let Some(parent) = node.get::<Src>(b"Parent") else {
                    break;
                };
                node = parent;
            }
            if let Some(v) = raw.get_raw::<Object>(b"Group") {
                self.copy(v, d.insert(Name(b"Group")), 0)?
            }
        }
        self.out.put(c)?;
        let saved = shared_core::appearance::saved_appearances(page);
        let appearances = saved
            .paints
            .into_iter()
            .map(|p| (self.reference(p.id), p.transform))
            .collect();
        self.drain()?;
        Ok(Form {
            id,
            appearances,
            missing: saved.missing,
            links: vec![],
        })
    }
}
fn has_predictor(s: &Stream) -> bool {
    [b"DecodeParms".as_slice(), b"DP"].iter().any(|key| {
        let active = |d: Src| d.get::<u32>(b"Predictor").unwrap_or(1) != 1;
        match s.dict().get::<Object>(key) {
            Some(Object::Dict(d)) => active(d),
            Some(Object::Array(a)) => a.filter_iter::<Src>().any(active),
            _ => false,
        }
    })
}

fn check_expansion(filters: &[Filter], mut size: u64, budget: u64) -> Result<()> {
    for filter in filters {
        let ratio = match filter {
            Filter::AsciiHexDecode | Filter::Crypt => 1,
            Filter::Ascii85Decode => 4,    // z represents four zero bytes
            Filter::RunLengthDecode => 64, // a pair repeats one byte up to 128 times
            Filter::FlateDecode => 1032,   // up to 258 bytes per two-bit length/distance pair
            Filter::LzwDecode => 4096,     // dictionary size bounds a single code
            _ => return Err(RenderError::InvalidOriginal),
        };
        size = size
            .checked_mul(ratio)
            .filter(|&n| n <= budget)
            .ok_or_else(|| fail("page filter exceeds decode budget"))?;
    }
    Ok(())
}

// Consecutive streams share graphics state. Match PDFium's space at stream boundaries.
fn combine(streams: &[Stream]) -> Result<Vec<u8>> {
    let mut left = 128 * 1024 * 1024u64;
    let mut zip = ZlibEncoder::new(Vec::new(), Compression::fast());
    for s in streams {
        let filters = s.filters();
        let raw = s.raw_data();
        let n = if filters.is_empty() {
            if raw.len() as u64 > left {
                return Err(fail("oversized page content"));
            }
            zip.write_all(&raw)?;
            raw.len() as u64
        } else if filters.as_slice() == [Filter::FlateDecode] && !has_predictor(s) {
            std::io::copy(&mut ZlibDecoder::new(raw.as_ref()).take(left + 1), &mut zip)
                .map_err(|_| RenderError::InvalidOriginal)?
        } else {
            // hayro materializes intermediate results. Check the maximum expansion
            // of every stage *before* asking it to decode a compound stream.
            check_expansion(&filters, raw.len() as u64, left)?;
            drop(raw);
            let data = s.decoded_data().map_err(|_| RenderError::InvalidOriginal)?;
            zip.write_all(&data)?;
            data.len() as u64
        };
        left = left
            .checked_sub(n)
            .ok_or_else(|| fail("oversized page content"))?;
        zip.write_all(b" ")?;
    }
    Ok(zip.finish()?)
}

pub fn import(
    out: &mut Output,
    pdf: &Pdf,
    indices: impl IntoIterator<Item = (u32, [f64; 4])>,
) -> Result<HashMap<u32, Form>> {
    let mut copier = Copier {
        xref: pdf.xref(),
        map: HashMap::new(),
        queue: vec![],
        out,
    };
    let mut result = HashMap::new();
    let pages = pdf.pages();
    let ids = pages
        .iter()
        .enumerate()
        .filter_map(|(i, p)| Some((p.raw().obj_id()?, i as u32)))
        .collect();
    for (i, bbox) in indices {
        let p = pages.get(i as usize).ok_or(RenderError::InvalidOriginal)?;
        let mut form = copier.page(p, bbox)?;
        if let Some(a) = p.raw().get::<Array>(b"Annots") {
            form.links = a
                .filter_iter::<Src>()
                .filter_map(|a| link(&a, &ids, pdf))
                .collect()
        }
        result.insert(i, form);
    }
    Ok(result)
}

fn named<'a>(xref: &'a XRef, key: &[u8]) -> Option<Object<'a>> {
    let root = xref.get::<Src>(xref.root_id())?;
    if let Some(v) = root.get::<Src>(b"Dests").and_then(|d| d.get::<Object>(key)) {
        return Some(v);
    }
    let mut tree = root.get::<Src>(b"Names")?.get::<Src>(b"Dests")?;
    for _ in 0..64 {
        if let Some(a) = tree.get::<Array>(b"Names") {
            let mut it = a.iter::<Object>();
            while let Some(Object::String(s)) = it.next() {
                let v = it.next()?;
                if s.as_bytes() == key {
                    return Some(v);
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
fn link(a: &Src, ids: &HashMap<Id, u32>, pdf: &Pdf) -> Option<Link> {
    let xref = pdf.xref();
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
    let mut dest = if let Some(d) = a.get::<Object>(b"Dest") {
        d
    } else {
        let action = a.get::<Src>(b"A")?;
        match action.get::<Key>(b"S")?.as_str() {
            "URI" => {
                let s = action.get::<hayro_syntax::object::String>(b"URI")?;
                let url = std::str::from_utf8(s.as_bytes()).ok()?;
                let (scheme, _) = url.split_once("://")?;
                if !(scheme.eq_ignore_ascii_case("http") || scheme.eq_ignore_ascii_case("https"))
                    || url::Url::parse(url).ok()?.host().is_none()
                {
                    return None;
                }
                return Some(Link {
                    rect,
                    target: Target::Url(url.to_owned()),
                });
            }
            "GoTo" => action.get::<Object>(b"D")?,
            _ => return None,
        }
    };
    dest = match dest {
        Object::String(s) => named(xref, s.as_bytes())?,
        Object::Name(n) => named(xref, n.as_ref())?,
        v => v,
    };
    if let Object::Dict(d) = dest {
        dest = d.get::<Object>(b"D")?
    }
    let Object::Array(arr) = dest else {
        return None;
    };
    let mut it = arr.iter::<Object>();
    let Object::Dict(p) = it.next()? else {
        return None;
    };
    let i = *ids.get(&p.obj_id()?)?;
    let point = match (it.next(), it.next(), it.next()) {
        (Some(Object::Name(n)), Some(x), Some(y)) if n.as_str() == "XYZ" => {
            let bounds = pdf.pages().get(i as usize)?.intersected_crop_box();
            let (left, top) = (bounds.x0, bounds.y1);
            match (x, y) {
                (Object::Number(x), Object::Number(y)) => Some([x.as_f64(), y.as_f64()]),
                (Object::Null(_), Object::Number(y)) => Some([left, y.as_f64()]),
                (Object::Number(x), Object::Null(_)) => Some([x.as_f64(), top]),
                _ => None,
            }
        }
        _ => None,
    };
    Some(Link {
        rect,
        target: Target::Page(i, point),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn multi_stream_decode_limits_intermediate_buffers_and_reports_corruption() {
        let mut src = pdf_writer::Pdf::new();
        src.catalog(Ref::new(1)).pages(Ref::new(2));
        src.pages(Ref::new(2)).count(0).kids([]);
        src.stream(Ref::new(3), b"invalid data")
            .pair(Name(b"Filter"), Name(b"FlateDecode"));
        src.stream(Ref::new(4), &[0; 256])
            .insert(Name(b"Filter"))
            .array()
            .items([Name(b"FlateDecode"), Name(b"FlateDecode")]);
        let pdf = Pdf::new(src.finish()).unwrap();
        let stream = |i| pdf.xref().get::<Stream>(Id::new(i, 0)).unwrap();
        assert!(matches!(
            combine(&[stream(3)]),
            Err(RenderError::InvalidOriginal)
        ));
        assert!(matches!(combine(&[stream(4)]), Err(RenderError::Render(_))));
    }
}
