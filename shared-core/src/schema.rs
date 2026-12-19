//! Loro storage schema. Lists contain real child maps, so concurrent edits
//! continue to address the same page or stroke after a move.

use std::collections::{BTreeSet, HashSet};

use loro::{Container, LoroDoc, LoroMap, LoroMovableList, LoroValue, ValueOrContainer, loro_value};

use crate::{
    Canvas, Error, NoteView, Page, PageKind, PdfSource, Pen, Points, Result, Rotation, Stroke, Uuid,
};

const SCHEMA_VERSION: i64 = 1;
const BRUSH_FIELDS: &[&str] = &[
    "tip",
    "blend",
    "streamline",
    "thinning",
    "easing",
    "taperStart",
    "taperEnd",
    "capStart",
    "capEnd",
    "chiselAngle",
    "chiselAspect",
    "dashPattern",
];
const SECTION_FIELDS: &[&str] = &["unitId", "kind", "hiddenBy", "flow", "blocks"];
const CANVAS_PAGE_FIELDS: &[&str] = &[
    "unitId",
    "kind",
    "hiddenBy",
    "extraRotation",
    "ink",
    "height",
    "template",
];
const PDF_PAGE_FIELDS: &[&str] = &[
    "unitId",
    "kind",
    "hiddenBy",
    "extraRotation",
    "ink",
    "source",
];

fn blank_paper() -> LoroValue {
    loro_value!({
        "pattern": "blank", "paperColor": 0xffffffff_u32, "lineColor": 0xffdddddd_u32,
        "spacing": 0.04, "topMargin": 0.0
    })
}

pub fn initialize(doc: &LoroDoc, id: Uuid) -> Result<()> {
    let meta = doc.get_map("meta");
    meta.insert("schemaVersion", SCHEMA_VERSION)?;
    meta.insert("docId", id.to_string())?;
    meta.insert("defaultPageHeight", Canvas::A4.height())?;
    meta.insert("defaultTemplate", blank_paper())?;
    doc.get_movable_list("units");
    doc.get_tree("outline");
    doc.commit();
    Ok(())
}

pub fn maps(list: &LoroMovableList) -> impl Iterator<Item = Result<LoroMap>> + '_ {
    (0..list.len()).map(|i| match list.get(i) {
        Some(ValueOrContainer::Container(Container::Map(map))) => Ok(map),
        _ => Err(Error::Invalid("list element")),
    })
}

pub fn ink(page: &LoroMap) -> Result<LoroMovableList> {
    match page.get("ink") {
        Some(ValueOrContainer::Container(Container::MovableList(list))) => Ok(list),
        _ => Err(Error::Invalid("ink")),
    }
}

pub fn child_map(map: &LoroMap, key: &'static str) -> Result<LoroMap> {
    match map.get(key) {
        Some(ValueOrContainer::Container(Container::Map(masks))) => Ok(masks),
        _ => Err(Error::Invalid(key)),
    }
}

fn string(value: &LoroValue) -> Result<&str> {
    value
        .as_string()
        .map(|s| s.as_str())
        .ok_or(Error::Invalid("string"))
}

fn integer(value: &LoroValue) -> Result<i64> {
    value.as_i64().copied().ok_or(Error::Invalid("integer"))
}

fn unsigned(value: &LoroValue) -> Result<u32> {
    integer(value)?
        .try_into()
        .map_err(|_| Error::Invalid("unsigned integer"))
}

fn number(value: &LoroValue) -> Result<f64> {
    value
        .as_double()
        .copied()
        .filter(|x| x.is_finite())
        .ok_or(Error::Invalid("number"))
}

fn parse_id(text: &str) -> Result<Uuid> {
    let id = Uuid::parse_str(text).map_err(|_| Error::Invalid("UUID"))?;
    require_v7(id)?;
    if id.to_string() != text {
        return Err(Error::Invalid("non-canonical UUID"));
    }
    Ok(id)
}

pub fn require_v7(id: Uuid) -> Result<()> {
    if id.get_version_num() != 7 || id.get_variant() != uuid::Variant::RFC4122 {
        return Err(Error::Invalid("UUIDv7"));
    }
    Ok(())
}

pub fn id(map: &LoroMap, key: &'static str) -> Result<Uuid> {
    match map.get(key) {
        Some(ValueOrContainer::Value(LoroValue::String(s))) => parse_id(&s),
        _ => Err(Error::Invalid(key)),
    }
}

fn exact_fields(value: &LoroValue, keys: &[&str], label: &'static str) -> Result<()> {
    let fields = value.as_map().ok_or(Error::Invalid(label))?;
    if fields.len() != keys.len() || !keys.iter().all(|&key| fields.contains_key(key)) {
        return Err(Error::Invalid(label));
    }
    Ok(())
}

fn choice(value: &LoroValue, allowed: &[&str], label: &'static str) -> Result<()> {
    if !allowed.contains(&string(value)?) {
        return Err(Error::Invalid(label));
    }
    Ok(())
}

fn covers_stroke(value: &LoroValue, end: f64) -> Result<bool> {
    let ranges = value.as_list().ok_or(Error::Invalid("erasure ranges"))?;
    if ranges.is_empty() {
        return Err(Error::Invalid("empty erasure"));
    }
    let mut previous = None;
    for range in ranges.iter() {
        exact_fields(range, &["start", "end"], "erasure range")?;
        let start = number(&range["start"])?;
        let stop = number(&range["end"])?;
        if start < 0.0 || start >= stop || stop > end || previous.is_some_and(|p| start <= p) {
            return Err(Error::Invalid("erasure range"));
        }
        previous = Some(stop);
    }
    Ok(ranges.len() == 1 && number(&ranges[0]["start"])? == 0.0 && previous == Some(end))
}

// The init commit can later be excluded from local undo. Its removal and the
// initialization are always exported together by the public editing session.
fn reveal(doc: &LoroDoc, masks: LoroMap) -> Result<()> {
    doc.set_next_commit_origin("init");
    doc.commit();
    masks.delete("init")?;
    Ok(())
}

pub fn append_page(doc: &LoroDoc, kind: PageKind) -> Result<Uuid> {
    let unit_id = Uuid::now_v7();
    let page = doc
        .get_movable_list("units")
        .push_container(LoroMap::new())?;
    page.insert("unitId", unit_id.to_string())?;
    page.insert("extraRotation", 0)?;
    page.insert_container("ink", LoroMovableList::new())?;
    match kind {
        PageKind::Pdf(source) => {
            page.insert("kind", "pdfPage")?;
            page.insert(
                "source",
                loro_value!({
                    "hash": source.hash(), "pageIndex": source.page_index,
                    "viewBox": source.view_box().to_vec(), "userUnit": source.user_unit(),
                    "rotation": source.rotation as u16
                }),
            )?;
        }
        PageKind::Canvas(canvas) => {
            page.insert("kind", "canvasPage")?;
            page.insert("height", canvas.height())?;
            page.insert("template", blank_paper())?;
        }
    }
    let hidden = page.insert_container("hiddenBy", LoroMap::new())?;
    hidden.insert("init", true)?;
    reveal(doc, hidden)?;
    Ok(unit_id)
}

fn brush(thinning: f64) -> LoroValue {
    loro_value!({
        "tip": "freehand", "blend": "normal", "streamline": 0.0,
        "thinning": thinning, "easing": "linear",
        "taperStart": 0.0, "taperEnd": 0.0, "capStart": "round", "capEnd": "round",
        "chiselAngle": 0.0, "chiselAspect": 1.0, "dashPattern": []
    })
}

fn identity_transform() -> LoroValue {
    loro_value!({"scale": 1.0, "angle": 0.0, "tx": 0.0, "ty": 0.0})
}

fn domain_end(points: &Points) -> f64 {
    (points.iter().len() - 1).max(1) as f64
}

pub fn full_span(points: &Points) -> LoroValue {
    loro_value!([{"start": 0.0, "end": domain_end(points)}])
}

pub fn append_stroke(
    doc: &LoroDoc,
    ink: &LoroMovableList,
    points: Points,
    pen: Pen,
) -> Result<Uuid> {
    let object_id = Uuid::now_v7();
    let stroke = ink.push_container(LoroMap::new())?;
    stroke.insert("objectId", object_id.to_string())?;
    let erased = stroke.insert_container("erasedSpans", LoroMap::new())?;
    erased.insert("init", full_span(&points))?;
    stroke.insert(
        "geometry",
        loro_value!({"kind": "stroke", "pointsBin": LoroValue::Binary(points.0)}),
    )?;
    stroke.insert("brush", brush(f64::from(pen.thinning())))?;
    stroke.insert("width", f64::from(pen.width()))?;
    stroke.insert("color", pen.color)?;
    stroke.insert("fill", 0)?;
    stroke.insert("transform", identity_transform())?;
    reveal(doc, erased)?;
    Ok(object_id)
}

pub fn points(fields: &LoroValue) -> Result<Points> {
    let geometry = &fields["geometry"];
    exact_fields(geometry, &["kind", "pointsBin"], "stroke geometry")?;
    if string(&geometry["kind"])? != "stroke" {
        return Err(Error::Invalid("geometry kind"));
    }
    let bytes = geometry["pointsBin"]
        .as_binary()
        .ok_or(Error::Invalid("pointsBin"))?;
    Points::parse(bytes.clone())
}

// Keep scanning after a recognized unsupported feature. Malformed records
// and duplicate identities anywhere in the note must still reject the input.
#[derive(Default)]
struct Reader {
    ids: HashSet<Uuid>,
    unsupported: Option<&'static str>,
}

impl Reader {
    fn entity_id(&mut self, text: &str) -> Result<Uuid> {
        let id = parse_id(text)?;
        if !self.ids.insert(id) {
            return Err(Error::Invalid("duplicate object ID"));
        }
        Ok(id)
    }

    fn reasons(
        &mut self,
        map: &LoroMap,
        stroke_end: Option<f64>,
    ) -> Result<(bool, BTreeSet<Uuid>)> {
        let values = map
            .get_value()
            .into_map()
            .map_err(|_| Error::Invalid("visibility masks"))?;
        let mut creation_undone = false;
        let mut ids = BTreeSet::new();
        for (key, value) in values.iter() {
            let replacement = key.strip_prefix("replaced:");
            if key == "init" {
                creation_undone = true;
            } else if let Some(target) = replacement {
                if stroke_end.is_none() {
                    return Err(Error::Invalid("page mask key"));
                }
                parse_id(target)?;
                self.unsupported.get_or_insert("geometry correction");
            } else {
                ids.insert(parse_id(key)?);
            }

            if let Some(end) = stroke_end {
                if !covers_stroke(value, end)? {
                    if key == "init" || replacement.is_some() {
                        return Err(Error::Invalid("whole-stroke mask"));
                    }
                    self.unsupported.get_or_insert("partial erasure");
                }
            } else if value != &LoroValue::Bool(true) {
                return Err(Error::Invalid("page visibility mask"));
            }
        }
        Ok((creation_undone, ids))
    }

    fn template(&mut self, template: &LoroValue) -> Result<()> {
        exact_fields(
            template,
            &["pattern", "paperColor", "lineColor", "spacing", "topMargin"],
            "canvas template",
        )?;
        choice(
            &template["pattern"],
            &["blank", "lined", "grid", "dotted", "cornell"],
            "template pattern",
        )?;
        unsigned(&template["paperColor"])?;
        unsigned(&template["lineColor"])?;
        if number(&template["spacing"])? <= 0.0 || number(&template["topMargin"])? < 0.0 {
            return Err(Error::Invalid("canvas template"));
        }
        if template != &blank_paper() {
            self.unsupported.get_or_insert("canvas template");
        }
        Ok(())
    }

    fn unit(&mut self, page: &LoroMap) -> Result<Option<Page>> {
        let fields = page.get_value();
        let unit_id = self.entity_id(string(&fields["unitId"])?)?;
        let (creation_undone, hidden_by) = self.reasons(&child_map(page, "hiddenBy")?, None)?;
        let kind = match string(&fields["kind"])? {
            "pdfPage" => {
                exact_fields(&fields, PDF_PAGE_FIELDS, "PDF page fields")?;
                let source = &fields["source"];
                exact_fields(
                    source,
                    &["hash", "pageIndex", "viewBox", "userUnit", "rotation"],
                    "PDF source",
                )?;
                let bounds = source["viewBox"]
                    .as_list()
                    .ok_or(Error::Invalid("viewBox"))?;
                let [x0, y0, x1, y1] = bounds.as_slice() else {
                    return Err(Error::Invalid("viewBox"));
                };
                PageKind::Pdf(PdfSource::new(
                    string(&source["hash"])?,
                    unsigned(&source["pageIndex"])?,
                    [number(x0)?, number(y0)?, number(x1)?, number(y1)?],
                    number(&source["userUnit"])?,
                    Rotation::try_from(integer(&source["rotation"])?)?,
                )?)
            }
            "canvasPage" => {
                exact_fields(&fields, CANVAS_PAGE_FIELDS, "canvas page fields")?;
                self.template(&fields["template"])?;
                PageKind::Canvas(Canvas::new(number(&fields["height"])?)?)
            }
            "markdownSection" => {
                exact_fields(&fields, SECTION_FIELDS, "Markdown section fields")?;
                if !matches!(
                    page.get("flow"),
                    Some(ValueOrContainer::Container(Container::Text(_)))
                ) {
                    return Err(Error::Invalid("section flow"));
                }
                let blocks = child_map(page, "blocks")?;
                for key in blocks.keys() {
                    self.entity_id(&key)?;
                }
                self.unsupported.get_or_insert("Markdown section");
                return Ok(None);
            }
            _ => return Err(Error::Invalid("page kind")),
        };
        let extra_rotation = Rotation::try_from(integer(&fields["extraRotation"])?)?;
        let mut strokes = Vec::new();
        for map in maps(&ink(page)?) {
            if let Some(stroke) = self.stroke(&map?)? {
                strokes.push(stroke);
            }
        }
        Ok(Some(Page {
            unit_id,
            kind,
            extra_rotation,
            hidden_by,
            creation_undone,
            strokes,
        }))
    }

    fn pen(&mut self, fields: &LoroValue) -> Result<Pen> {
        let style = &fields["brush"];
        exact_fields(style, BRUSH_FIELDS, "brush fields")?;
        choice(
            &style["tip"],
            &["freehand", "uniform", "chisel"],
            "brush tip",
        )?;
        choice(&style["blend"], &["normal", "multiply"], "brush blend")?;
        choice(
            &style["easing"],
            &["linear", "quadratic", "sine", "cubic"],
            "brush easing",
        )?;
        for cap in ["capStart", "capEnd"] {
            choice(&style[cap], &["round", "butt", "square"], cap)?;
        }
        let thinning = number(&style["thinning"])?;
        let aspect = number(&style["chiselAspect"])?;
        number(&style["chiselAngle"])?;
        if !(-1.0..=1.0).contains(&thinning)
            || !(0.0..1.0).contains(&number(&style["streamline"])?)
            || number(&style["taperStart"])? < 0.0
            || number(&style["taperEnd"])? < 0.0
            || aspect <= 0.0
            || aspect > 1.0
        {
            return Err(Error::Invalid("brush parameters"));
        }
        let dash = style["dashPattern"]
            .as_list()
            .ok_or(Error::Invalid("dash pattern"))?;
        if !dash.len().is_multiple_of(2) {
            return Err(Error::Invalid("dash pattern"));
        }
        for length in dash.iter() {
            if number(length)? <= 0.0 {
                return Err(Error::Invalid("dash length"));
            }
        }
        // Compare in wire precision before narrowing for the rendering API.
        if style != &brush(thinning) {
            self.unsupported.get_or_insert("brush parameters");
        }
        Pen::new(
            unsigned(&fields["color"])?,
            number(&fields["width"])? as f32,
            thinning as f32,
        )
    }

    fn stroke(&mut self, stroke: &LoroMap) -> Result<Option<Stroke>> {
        let fields = stroke.get_value();
        let object_id = self.entity_id(string(&fields["objectId"])?)?;
        let pen = self.pen(&fields)?;
        let transform = &fields["transform"];
        exact_fields(
            transform,
            &["scale", "angle", "tx", "ty"],
            "stroke transform",
        )?;
        if number(&transform["scale"])? <= 0.0 {
            return Err(Error::Invalid("transform scale"));
        }
        for key in ["angle", "tx", "ty"] {
            number(&transform[key])?;
        }
        if transform != &identity_transform() {
            self.unsupported.get_or_insert("stroke transform");
        }
        let fill = unsigned(&fields["fill"])?;
        let erased = child_map(stroke, "erasedSpans")?;
        if matches!(
            string(&fields["geometry"]["kind"])?,
            "line" | "arrow" | "polyline" | "polygon" | "rectangle" | "ellipse" | "arc"
        ) {
            self.unsupported.get_or_insert("geometric shape");
            return Ok(None);
        }
        let points = points(&fields)?;
        if fill != 0 {
            return Err(Error::Invalid("freehand fill"));
        }
        let (creation_undone, erased_by) = self.reasons(&erased, Some(domain_end(&points)))?;
        Ok(Some(Stroke {
            object_id,
            erased_by,
            creation_undone,
            points,
            pen,
        }))
    }
}

pub fn view(doc: &LoroDoc) -> Result<NoteView> {
    let fields = doc.get_map("meta").get_value();
    let version = integer(&fields["schemaVersion"])?;
    if version != SCHEMA_VERSION {
        return Err(Error::UnsupportedSchema(version));
    }
    let mut reader = Reader::default();
    reader.template(&fields["defaultTemplate"])?;
    let default_canvas = Canvas::new(number(&fields["defaultPageHeight"])?)?;
    let doc_id = reader.entity_id(string(&fields["docId"])?)?;
    let mut pages = Vec::new();
    for map in maps(&doc.get_movable_list("units")) {
        if let Some(page) = reader.unit(&map?)? {
            pages.push(page);
        }
    }
    if let Some(feature) = reader.unsupported {
        return Err(Error::UnsupportedFeature(feature));
    }
    Ok(NoteView {
        doc_id,
        default_canvas,
        pages,
    })
}
