//! Saved PDF annotation appearances in source-page order, before page rotation.
use crate::{Error, Result, media::open_pdf};
use hayro_syntax::object::{Array, Dict, MaybeRef, Name, Object, Stream};
pub use hayro_syntax::{PdfData, object::ObjectIdentifier};
use std::collections::BTreeMap;

#[derive(Debug, PartialEq)]
pub struct Placement {
    pub id: ObjectIdentifier,
    /// Outer transform only. Invoking the Form XObject applies its own Matrix.
    pub transform: [f64; 6],
}

#[derive(Default)]
pub struct PageAppearances {
    pub paints: Vec<Placement>,
    pub missing: bool,
}

/// Inspect only requested zero-based pages of one original. Render with automatic
/// annotations disabled when applying these placements.
pub fn page_appearances(
    data: impl Into<PdfData>,
    indices: impl IntoIterator<Item = u32>,
) -> Result<BTreeMap<u32, PageAppearances>> {
    let pdf = open_pdf(data.into())?;
    let pages = pdf.pages();
    let mut result = BTreeMap::new();
    for index in indices {
        let page = pages
            .get(index as usize)
            .ok_or(Error::Invalid("PDF page index"))?;
        result
            .entry(index)
            .or_insert_with(|| saved_appearances(page));
    }
    Ok(result)
}

/// Reuse a parsed original when the caller also needs its resources and links.
pub fn saved_appearances(page: &hayro_syntax::page::Page<'_>) -> PageAppearances {
    let xref = page.xref();
    let page = page.raw();
    let mut result = PageAppearances::default();
    let Some(annots) = page.get::<Array<'_>>(b"Annots") else {
        return result;
    };
    // A dangling reference is a PDF null, not the end of the array.
    for entry in annots.raw_iter() {
        let obj = match entry {
            MaybeRef::Ref(r) => xref.get::<Object<'_>>(r.into()),
            MaybeRef::NotRef(obj) => Some(obj),
        };
        let annot = match obj {
            None | Some(Object::Null(_)) => continue,
            Some(Object::Dict(dict)) => dict,
            Some(_) => {
                result.missing = true;
                continue;
            }
        };
        const INVISIBLE_OR_HIDDEN_OR_NO_VIEW: i32 = 1 | 2 | 32;
        if annot.get::<i32>(b"F").unwrap_or(0) & INVISIBLE_OR_HIDDEN_OR_NO_VIEW != 0 {
            continue;
        }
        match placement(&annot) {
            Some(Some(p)) => result.paints.push(p),
            Some(None) => (),
            None => {
                if !annot
                    .get::<Name<'_>>(b"Subtype")
                    .is_some_and(|name| matches!(name.as_str(), "Link" | "Popup"))
                {
                    result.missing = true;
                }
            }
        }
    }
    result
}
fn numbers<const N: usize>(dict: &Dict<'_>, key: &[u8]) -> Option<[f64; N]> {
    let array = dict.get::<Array<'_>>(key)?;
    let mut iter = array.iter::<f64>();
    let mut result = [0.; N];
    for value in &mut result {
        *value = iter.next().filter(|v| v.is_finite())?;
    }
    array.raw_iter().nth(N).is_none().then_some(result)
}

// A valid empty appearance (e.g. an unchecked widget) paints nothing.
fn placement(annot: &Dict<'_>) -> Option<Option<Placement>> {
    let ap = annot.get::<Dict<'_>>(b"AP")?;
    let stream = match ap.get::<Object<'_>>(b"N")? {
        Object::Stream(s) => s,
        Object::Dict(states) => states.get::<Stream<'_>>(annot.get::<Name<'_>>(b"AS")?)?,
        _ => return None,
    };
    let id = stream.obj_id();
    let form = stream.dict();
    let [x, y, r, t] = numbers(annot, b"Rect")?;
    let [l, b, h, v] = numbers(form, b"BBox")?;
    let [a, m, c, d, e, f] = if form.contains_key(b"Matrix") {
        numbers(form, b"Matrix")?
    } else {
        [1., 0., 0., 1., 0., 0.]
    };
    // Transform all four corners: a rotated or sheared BBox is not axis aligned.
    let (mut left, mut bottom, mut right, mut top) = (
        f64::INFINITY,
        f64::INFINITY,
        f64::NEG_INFINITY,
        f64::NEG_INFINITY,
    );
    for (u, w) in [(l, b), (l, v), (h, b), (h, v)] {
        let (px, py) = (a * u + c * w + e, m * u + d * w + f);
        left = left.min(px);
        right = right.max(px);
        bottom = bottom.min(py);
        top = top.max(py);
    }
    if left == right || bottom == top || x == r || y == t {
        return Some(None);
    }
    let sx = (r - x).abs() / (right - left);
    let sy = (t - y).abs() / (top - bottom);
    let transform = [sx, 0., 0., sy, x.min(r) - left * sx, y.min(t) - bottom * sy];
    if !transform.iter().all(|n| n.is_finite()) || sx == 0. || sy == 0. {
        return None;
    }
    Some(Some(Placement { id, transform }))
}
