//! Saved PDF annotation appearances in source-page order, before page rotation.
use crate::{Error, Result, media::open_pdf};
use hayro_syntax::object::{Array, Dict, MaybeRef, Name, Object, Stream};
use hayro_syntax::xref::XRef;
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
    let layers = LayerDefaults::new(&pdf);
    let mut result = BTreeMap::new();
    for index in indices {
        let page = pages
            .get(index as usize)
            .ok_or(Error::Invalid("PDF page index"))?;
        result
            .entry(index)
            .or_insert_with(|| layers.saved_appearances(page));
    }
    Ok(result)
}

/// Default viewing state of the original's optional content groups.
#[derive(Default)]
pub struct LayerDefaults(BTreeMap<ObjectIdentifier, bool>);

fn is_group(dict: &Dict) -> bool {
    dict.get::<Name>(b"Type")
        .is_some_and(|name| name.as_str() == "OCG")
}

impl LayerDefaults {
    pub fn new(pdf: &hayro_syntax::Pdf) -> Self {
        let xref = pdf.xref();
        let Some(props) = xref
            .get::<Dict>(xref.root_id())
            .and_then(|root| root.get::<Dict>(b"OCProperties"))
        else {
            return Self::default();
        };
        let config = props.get::<Dict>(b"D").unwrap_or_default();
        let groups = |dict: &Dict, key: &[u8]| {
            dict.get::<Array>(key)
                .into_iter()
                .flat_map(|a| a.raw_iter())
                .filter_map(|v| match v {
                    MaybeRef::Ref(id) => Some(ObjectIdentifier::from(id)),
                    _ => None,
                })
                .collect::<Vec<_>>()
        };
        let base = !config
            .get::<Name>(b"BaseState")
            .is_some_and(|n| n.as_str() == "OFF");
        let mut states: BTreeMap<_, _> = groups(&props, b"OCGs")
            .into_iter()
            .map(|id| (id, base))
            .collect();
        for (key, on) in [(b"ON".as_slice(), true), (b"OFF", false)] {
            for id in groups(&config, key) {
                // A group omitted from the catalog list can still be explicitly disabled.
                if states.contains_key(&id) || xref.get::<Dict>(id).as_ref().is_some_and(is_group) {
                    states.insert(id, on);
                }
            }
        }
        let events = config.get::<Array>(b"AS");
        for event in events.iter().flat_map(|a| a.filter_iter::<Dict>()) {
            if !event
                .get::<Name>(b"Event")
                .is_some_and(|n| n.as_str() == "View")
                || !event
                    .get::<Array>(b"Category")
                    .is_some_and(|a| a.filter_iter::<Name>().any(|n| n.as_str() == "View"))
            {
                continue;
            }
            let selected = if event.contains_key(b"OCGs") {
                groups(&event, b"OCGs")
            } else {
                states.keys().copied().collect()
            };
            for id in selected {
                let view = xref
                    .get::<Dict>(id)
                    .and_then(|g| g.get::<Dict>(b"Usage"))
                    .and_then(|d| d.get::<Dict>(b"View"))
                    .and_then(|d| d.get::<Name>(b"ViewState"));
                if let (Some(v), Some(state)) = (view, states.get_mut(&id)) {
                    *state = v.as_str() != "OFF";
                }
            }
        }
        Self(states)
    }
    pub fn groups(&self) -> impl Iterator<Item = (ObjectIdentifier, bool)> + '_ {
        self.0.iter().map(|(&id, &on)| (id, on))
    }
    // Evaluate the PDF array directly. Limit both nesting and work because
    // indirect subexpressions can be referenced more than once.
    fn expression(
        &self,
        expr: &Array,
        xref: &XRef,
        depth: usize,
        remaining: &mut usize,
    ) -> Option<bool> {
        let depth = depth.checked_sub(1)?;
        // A dangling reference must not terminate an And expression early.
        let mut items = expr.raw_iter();
        let op = match items.next()? {
            MaybeRef::NotRef(Object::Name(name)) => name,
            MaybeRef::Ref(r) => xref.get::<Name>(r.into())?,
            _ => return None,
        };
        let mut values = items.map(|item| {
            *remaining = remaining.checked_sub(1)?;
            match item {
                MaybeRef::Ref(r) => {
                    let id = ObjectIdentifier::from(r);
                    if let Some(&on) = self.0.get(&id) {
                        return Some(on);
                    }
                    match xref.get::<Object>(id)? {
                        Object::Array(nested) => self.expression(&nested, xref, depth, remaining),
                        // Unlisted groups default to on, as in the legacy membership policy.
                        Object::Dict(group) if is_group(&group) => Some(true),
                        _ => None,
                    }
                }
                MaybeRef::NotRef(Object::Array(nested)) => {
                    self.expression(&nested, xref, depth, remaining)
                }
                _ => None,
            }
        });
        let first = values.next()??;
        match op.as_str() {
            "Not" if values.next().is_none() => Some(!first),
            "And" => values.try_fold(first, |a, b| Some(a & b?)),
            "Or" => values.try_fold(first, |a, b| Some(a | b?)),
            _ => None,
        }
    }
    pub fn visible(&self, annot: &Dict, xref: &XRef) -> bool {
        let Some(oc) = annot.get::<Dict>(b"OC") else {
            return true;
        };
        let enabled = |group: &Dict| {
            group
                .obj_id()
                .and_then(|id| self.0.get(&id))
                .copied()
                .unwrap_or(true)
        };
        if !oc
            .get::<Name>(b"Type")
            .is_some_and(|name| name.as_str() == "OCMD")
        {
            return enabled(&oc);
        }
        if oc.contains_key(b"VE") {
            // Only explicit null is equivalent to omission. A broken reference
            // must not fall back to a policy that could reveal hidden content.
            match oc.get::<Object>(b"VE") {
                Some(Object::Null(_)) => (),
                Some(Object::Array(expr)) => {
                    return self.expression(&expr, xref, 32, &mut 4096).unwrap_or(false);
                }
                _ => return false,
            }
        }
        let members = match oc.get::<Object>(b"OCGs") {
            Some(Object::Dict(group)) => vec![enabled(&group)],
            Some(Object::Array(groups)) => {
                groups.filter_iter::<Dict>().map(|g| enabled(&g)).collect()
            }
            _ => return true,
        };
        if members.is_empty() {
            return true;
        }
        match oc.get::<Name>(b"P").as_ref().map(|n| n.as_str()) {
            Some("AllOn") => members.iter().all(|&on| on),
            Some("AnyOff") => members.iter().any(|&on| !on),
            Some("AllOff") => members.iter().all(|&on| !on),
            _ => members.iter().any(|&on| on),
        }
    }
    pub fn saved_appearances(&self, page: &hayro_syntax::page::Page<'_>) -> PageAppearances {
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
            if !self.visible(&annot, xref)
                || annot.get::<i32>(b"F").unwrap_or(0) & INVISIBLE_OR_HIDDEN_OR_NO_VIEW != 0
            {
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
