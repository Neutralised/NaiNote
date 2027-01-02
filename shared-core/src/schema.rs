use std::collections::{BTreeMap, BTreeSet, HashSet};

use loro::{
    Container, ContainerID, ContainerTrait, ExpandType, Index, LoroDoc, LoroMap, LoroMovableList,
    LoroText, LoroTree, LoroValue, StyleConfig, StyleConfigMap, TreeParentId, ValueOrContainer,
    loro_value,
};

use crate::{
    AssetHash, Canvas, Error, HiddenRef, InkRange, NoteAssets, NoteView, Page, PageKind, PdfSource,
    Pen, Points, Result, Rotation, Stroke, Uuid,
};

pub const SCHEMA_VERSION: i64 = 1;

const META_FIELDS: &[&str] = &[
    "docId",
    "schemaVersion",
    "defaultPageHeight",
    "defaultTemplate",
];
const PDF_PAGE_FIELDS: &[&str] = &[
    "unitId",
    "kind",
    "hiddenBy",
    "source",
    "extraRotation",
    "ink",
];
const CANVAS_PAGE_FIELDS: &[&str] = &[
    "unitId",
    "kind",
    "hiddenBy",
    "height",
    "template",
    "extraRotation",
    "ink",
];
const SECTION_FIELDS: &[&str] = &["unitId", "kind", "hiddenBy", "flow", "blocks", "layers"];
const STROKE_FIELDS: &[&str] = &[
    "objectId",
    "erasedSpans",
    "geometry",
    "brush",
    "width",
    "color",
    "fill",
    "transform",
];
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
const OUTLINE_NODE_FIELDS: &[&str] = &["bookmarkId", "hiddenBy", "title", "target"];

pub(crate) fn blank_paper() -> LoroValue {
    loro_value!({
        "pattern": "blank", "paperColor": 0xffff_ffffu32, "lineColor": 0xffdd_ddddu32,
        "spacing": 0.04, "topMargin": 0.0
    })
}

fn legacy_blank_paper_e0() -> LoroValue {
    loro_value!({
        "pattern": "blank", "paperColor": 0xffff_ffffu32, "lineColor": 0xffe0_e0e0u32,
        "spacing": 0.04, "topMargin": 0.0
    })
}

/// Configure Loro rich-text style expansion rules (`docs/data_model.md` §各类块的内容):
/// `bold`, `italic`, `strikethrough`, and `highlight` expand at the end (`After`),
/// whereas `blockId`, `link`, `code`, and `math` do not expand at either boundary (`None`).
pub fn configure_note(doc: &LoroDoc) {
    let mut styles = StyleConfigMap::new();
    for non_expanding in ["blockId", "link", "code", "math", "mdSyntax", "moveId"] {
        styles.insert(
            non_expanding.into(),
            StyleConfig {
                expand: ExpandType::None,
            },
        );
    }
    for after_expanding in ["bold", "italic", "strikethrough", "highlight"] {
        styles.insert(
            after_expanding.into(),
            StyleConfig {
                expand: ExpandType::After,
            },
        );
    }
    doc.config_text_style(styles);
    doc.get_tree("outline").enable_fractional_index(0);
}

pub fn initialize(doc: &LoroDoc, id: Uuid) -> Result<()> {
    configure_note(doc);
    let meta = doc.get_map("meta");
    meta.insert("docId", id.to_string())?;
    meta.insert("schemaVersion", SCHEMA_VERSION)?;
    meta.insert("defaultPageHeight", Canvas::A4.height())?;
    meta.insert("defaultTemplate", blank_paper())?;
    doc.commit();
    Ok(())
}

pub fn require_v7(id: Uuid) -> Result<Uuid> {
    match (id.get_version_num(), id.get_variant()) {
        (7, uuid::Variant::RFC4122) => Ok(id),
        _ => Err(Error::Invalid("UUIDv7 identifier")),
    }
}

pub fn parse_id(text: &str) -> Result<Uuid> {
    if text.len() != 36
        || !text
            .bytes()
            .all(|b| b.is_ascii_digit() || b.is_ascii_lowercase() || b == b'-')
    {
        return Err(Error::Invalid("UUIDv7 identifier"));
    }
    let id = Uuid::parse_str(text).map_err(|_| Error::Invalid("UUIDv7 identifier"))?;
    require_v7(id)
}

pub fn id(container: &LoroMap, key: &'static str) -> Result<Uuid> {
    parse_id(string(&container.get_value()[key])?)
}

pub fn child_map(container: &LoroMap, key: &'static str) -> Result<LoroMap> {
    match container.get(key) {
        Some(ValueOrContainer::Container(Container::Map(map))) => Ok(map),
        _ => Err(Error::Invalid(key)),
    }
}

pub fn child_text(container: &LoroMap, key: &'static str) -> Result<LoroText> {
    match container.get(key) {
        Some(ValueOrContainer::Container(Container::Text(text))) => Ok(text),
        _ => Err(Error::Invalid(key)),
    }
}

pub fn ink(page: &LoroMap) -> Result<LoroMovableList> {
    match page.get("ink") {
        Some(ValueOrContainer::Container(Container::MovableList(list))) => Ok(list),
        _ => Err(Error::Invalid("ink layer")),
    }
}

pub fn maps(list: &LoroMovableList) -> impl Iterator<Item = Result<LoroMap>> + '_ {
    (0..list.len()).map(|index| match list.get(index) {
        Some(ValueOrContainer::Container(Container::Map(map))) => Ok(map),
        _ => Err(Error::Invalid("list item")),
    })
}

pub(crate) fn string(value: &LoroValue) -> Result<&str> {
    value
        .as_string()
        .map(|s| s.as_str())
        .ok_or(Error::Invalid("string"))
}

pub(crate) fn integer(value: &LoroValue) -> Result<i64> {
    value.as_i64().copied().ok_or(Error::Invalid("integer"))
}

pub(crate) fn unsigned(value: &LoroValue) -> Result<u32> {
    u32::try_from(integer(value)?).map_err(|_| Error::Invalid("unsigned integer"))
}

pub(crate) fn number(value: &LoroValue) -> Result<f64> {
    let n = match value {
        LoroValue::Double(v) => *v,
        LoroValue::I64(v) => *v as f64,
        _ => return Err(Error::Invalid("number")),
    };
    n.is_finite().then_some(n).ok_or(Error::Invalid("number"))
}

pub(crate) fn exact_fields(value: &LoroValue, keys: &[&str], label: &'static str) -> Result<()> {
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

fn read_ranges(value: &LoroValue, end: Option<f64>) -> Result<Vec<InkRange>> {
    let ranges = value.as_list().ok_or(Error::Invalid("erasure ranges"))?;
    if ranges.is_empty() {
        return Err(Error::Invalid("empty erasure"));
    }
    let mut parsed = Vec::<InkRange>::new();
    for range in ranges.iter() {
        exact_fields(range, &["start", "end"], "erasure range")?;
        let start = number(&range["start"])?;
        let stop = number(&range["end"])?;
        if start < 0.0
            || start >= stop
            || end.is_some_and(|e| stop > e)
            || parsed.last().is_some_and(|p| start <= p.end)
        {
            return Err(Error::Invalid("erasure range"));
        }
        parsed.push(InkRange { start, end: stop });
    }
    Ok(parsed)
}

// The init commit is excluded from local undo. Its removal and the
// initialization are always exported together by the public editing session.
pub(crate) fn reveal(doc: &LoroDoc, masks: LoroMap) -> Result<()> {
    doc.set_next_commit_origin("init");
    doc.commit();
    masks.delete("init")?;
    Ok(())
}

pub fn insert_page(doc: &LoroDoc, kind: PageKind, pos: usize) -> Result<Uuid> {
    let unit_id = Uuid::now_v7();
    let page = doc
        .get_movable_list("units")
        .insert_container(pos, LoroMap::new())?;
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

fn brush(thinning: f64, multiply: bool) -> LoroValue {
    let blend = if multiply { "multiply" } else { "normal" };
    loro_value!({
        "tip": "freehand", "blend": blend, "streamline": 0.0,
        "thinning": thinning, "easing": "linear",
        "taperStart": 0.0, "taperEnd": 0.0, "capStart": "round", "capEnd": "round",
        "chiselAngle": 0.0, "chiselAspect": 1.0, "dashPattern": []
    })
}

pub fn read_transform(stroke: &LoroMap) -> Result<(f64, f64, f64, f64)> {
    parse_transform(&stroke.get_value()["transform"])
}

fn parse_transform(transform: &LoroValue) -> Result<(f64, f64, f64, f64)> {
    exact_fields(
        transform,
        &["scale", "angle", "tx", "ty"],
        "stroke transform",
    )?;
    let scale = number(&transform["scale"])?;
    if scale <= 0.0 {
        return Err(Error::Invalid("transform scale"));
    }
    let angle = number(&transform["angle"])?;
    let tx = number(&transform["tx"])?;
    let ty = number(&transform["ty"])?;
    Ok((scale, angle, tx, ty))
}

pub fn make_transform(scale: f64, angle: f64, tx: f64, ty: f64) -> LoroValue {
    loro_value!({"scale": scale, "angle": angle, "tx": tx, "ty": ty})
}

pub fn read_stroke(stroke: &LoroMap) -> Result<Option<Stroke>> {
    Reader::new().stroke(stroke)
}

fn identity_transform() -> LoroValue {
    loro_value!({"scale": 1.0, "angle": 0.0, "tx": 0.0, "ty": 0.0})
}

pub fn domain_end(points: &Points) -> f64 {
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
    let (object_id, _, erased) = insert_stroke_init(
        ink,
        ink.len(),
        points,
        brush(f64::from(pen.thinning()), pen.multiply),
        f64::from(pen.width()),
        pen.color,
        identity_transform(),
    )?;
    reveal(doc, erased)?;
    Ok(object_id)
}

/// Insert a new freehand stroke at `pos` with its `"init"` mask set, without
/// committing yet so callers can batch multiple insertions into one `"init"` commit.
pub fn insert_stroke_init(
    ink: &LoroMovableList,
    pos: usize,
    points: Points,
    brush_val: LoroValue,
    width: f64,
    color: u32,
    transform: LoroValue,
) -> Result<(Uuid, LoroMap, LoroMap)> {
    let object_id = Uuid::now_v7();
    let stroke = ink.insert_container(pos, LoroMap::new())?;
    stroke.insert("objectId", object_id.to_string())?;
    let erased = stroke.insert_container("erasedSpans", LoroMap::new())?;
    erased.insert("init", full_span(&points))?;
    stroke.insert(
        "geometry",
        loro_value!({"kind": "stroke", "pointsBin": LoroValue::Binary(points.0)}),
    )?;
    stroke.insert("brush", brush_val)?;
    stroke.insert("width", width)?;
    stroke.insert("color", color)?;
    stroke.insert("fill", 0)?;
    stroke.insert("transform", transform)?;
    Ok((object_id, stroke, erased))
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

/// Unified single-pass `schemaVersion = 1` note inspection result.
///
/// `NoteReplica` requires zero `unprojected_invalid` errors (enforcing full v1 schema
/// integrity), while `NoteDoc` additionally requires `unsupported.is_none()` so features
/// not yet rendered by `NoteView` report `Error::UnsupportedFeature` at the session boundary.
pub struct InspectedNote {
    pub doc_id: Uuid,
    pub default_canvas: Canvas,
    pub pages: Vec<Page>,
    pub assets: NoteAssets,
    unsupported: Option<&'static str>,
    unprojected_invalid: Option<(&'static str, Error)>,
}

impl InspectedNote {
    pub fn into_replica(self) -> Result<(Uuid, NoteAssets)> {
        if let Some((_, err)) = self.unprojected_invalid {
            return Err(err);
        }
        Ok((self.doc_id, self.assets))
    }

    pub fn into_client_view(self) -> Result<(Uuid, NoteAssets, NoteView)> {
        if let Some((feature, _)) = self.unprojected_invalid {
            return Err(Error::UnsupportedFeature(feature));
        }
        if let Some(feature) = self.unsupported {
            return Err(Error::UnsupportedFeature(feature));
        }
        let view = NoteView {
            doc_id: self.doc_id,
            default_canvas: self.default_canvas,
            pages: self.pages,
        };
        Ok((self.doc_id, self.assets, view))
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Pattern {
    Blank,
    Lined,
    Grid,
    Dotted,
    Cornell,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Paper {
    pub pattern: Pattern,
    pub paper_color: u32,
    pub line_color: u32,
    pub spacing: f64,
    pub top_margin: f64,
}

impl Paper {
    pub(crate) fn parse(template: &LoroValue) -> Result<Self> {
        exact_fields(
            template,
            &["pattern", "paperColor", "lineColor", "spacing", "topMargin"],
            "canvas template",
        )?;
        let pattern = match string(&template["pattern"])? {
            "blank" => Pattern::Blank,
            "lined" => Pattern::Lined,
            "grid" => Pattern::Grid,
            "dotted" => Pattern::Dotted,
            "cornell" => Pattern::Cornell,
            _ => return Err(Error::Invalid("template pattern")),
        };
        let spacing = number(&template["spacing"])?;
        let top_margin = number(&template["topMargin"])?;
        if spacing <= 0. || top_margin < 0. {
            return Err(Error::Invalid("canvas template"));
        }
        Ok(Self {
            pattern,
            spacing,
            top_margin,
            paper_color: unsigned(&template["paperColor"])?,
            line_color: unsigned(&template["lineColor"])?,
        })
    }
}

pub enum ExportUnit {
    Page(Page, Option<Paper>),
    Markdown {
        section: crate::markdown::Section,
        sheets: Vec<Page>,
    },
}

impl crate::NoteReplica {
    /// Only pin inputs read by the exporter. Reflow does not consume chapter PDFs.
    /// Ordinary pages need no stroke decoding during submission.
    pub fn export_assets(&self, format: ExportFormat) -> Result<Vec<AssetHash>> {
        if !self.assets().values().any(|usage| usage.required) {
            return Ok(vec![]);
        }
        Ok(collect_assets(self.raw_doc(), AssetUse::Export(format))?
            .into_keys()
            .collect())
    }

    /// Resolve all visible units from this one version, including the physical
    /// chapter layers which are separate from inline handwriting blocks.
    pub fn export_view(&self) -> Result<ExportView> {
        let mut units = Vec::new();
        for item in maps(&self.raw_doc().get_movable_list("units")) {
            let unit = item?;
            if !child_map(&unit, "hiddenBy")?.is_empty() {
                continue;
            }
            if unit.get("layers").is_some() {
                let section = crate::markdown::project_section(&unit, id(&unit, "unitId")?, false)?;
                let mut sheets = match &section.layout {
                    Some(layout) => {
                        let mut pages = crate::layout::sheets(&unit, layout, true)?;
                        if !layout.matches(&section) {
                            // Preserve the writing coordinates, never the obsolete text.
                            for page in &mut pages {
                                page.kind = PageKind::Canvas(Canvas::new(page.kind.height())?);
                            }
                        }
                        pages
                    }
                    None => Vec::new(),
                };
                // Interior gaps carry the original layer index if a stale chapter
                // grows again during export. Only empty trailing sheets can go.
                while sheets.last().is_some_and(|sheet| {
                    matches!(sheet.kind, PageKind::Canvas(_))
                        && sheet.visible_strokes().next().is_none()
                }) {
                    sheets.pop();
                }
                units.push(ExportUnit::Markdown { section, sheets });
                continue;
            }
            let mut reader = Reader::new();
            let (page, paper) = reader
                .unit(&unit, Projection::Export)?
                .ok_or(Error::Invalid("page"))?;
            if let Some(feature) = reader.unsupported {
                return Err(Error::UnsupportedFeature(feature));
            }
            units.push(ExportUnit::Page(page, paper));
        }
        let default_canvas = Canvas::new(number(
            &self.raw_doc().get_map("meta").get_value()["defaultPageHeight"],
        )?)?;
        let bookmarks = visible_bookmarks(&self.raw_doc().get_tree("outline"), &units)?;
        Ok(ExportView {
            default_canvas,
            units,
            bookmarks,
        })
    }
}

pub struct ExportView {
    pub default_canvas: Canvas,
    pub units: Vec<ExportUnit>,
    /// Depth-first in document order. A missing parent denotes a root.
    pub bookmarks: Vec<Bookmark>,
}

pub struct Bookmark {
    pub id: Uuid,
    pub parent: Option<Uuid>,
    pub title: String,
    pub target: BookmarkTarget,
}

#[derive(Debug, PartialEq)]
pub enum BookmarkTarget {
    Group,
    Unit(Uuid, Option<(f64, f64)>),
    Block(Uuid, Uuid),
}

fn visible_bookmarks(tree: &LoroTree, units: &[ExportUnit]) -> Result<Vec<Bookmark>> {
    let mut pending: Vec<_> = tree.roots().into_iter().rev().map(|n| (n, None)).collect();
    if pending.is_empty() {
        return Ok(vec![]);
    }
    let mut ids = HashSet::new();
    let mut blocks = HashSet::new();
    for unit in units {
        match unit {
            ExportUnit::Page(p, _) => {
                ids.insert(p.unit_id);
            }
            ExportUnit::Markdown { section, .. } => {
                ids.insert(section.id);
                blocks.extend(
                    section
                        .blocks
                        .iter()
                        .filter_map(|b| b.id.map(|id| (section.id, id))),
                );
            }
        }
    }
    let mut nodes = vec![];
    while let Some((node, parent)) = pending.pop() {
        let meta = tree.get_meta(node)?;
        if !child_map(&meta, "hiddenBy")?.is_empty() {
            continue;
        }
        let id = id(&meta, "bookmarkId")?;
        let fields = meta.get_value();
        nodes.push(Bookmark {
            id,
            parent,
            title: string(&fields["title"])?.into(),
            target: outline_target(&fields["target"])?,
        });
        pending.extend(
            tree.children(node)
                .unwrap_or_default()
                .into_iter()
                .rev()
                .map(|child| (child, Some(id))),
        );
    }
    // A missing target survives as a group only if it has a surviving child.
    let mut parents = HashSet::new();
    nodes.reverse();
    nodes.retain_mut(|node| {
        let visible = match node.target {
            BookmarkTarget::Group => true,
            BookmarkTarget::Unit(id, _) => ids.contains(&id),
            BookmarkTarget::Block(id, b) => blocks.contains(&(id, b)),
        };
        if !visible {
            if !parents.contains(&node.id) {
                return false;
            }
            node.target = BookmarkTarget::Group;
        }
        if let Some(parent) = node.parent {
            parents.insert(parent);
        }
        true
    });
    nodes.reverse();
    Ok(nodes)
}

enum Projection {
    Layout,
    Client,
    Export,
}

struct Reader {
    ids: HashSet<Uuid>,
    unsupported: Option<&'static str>,
    unprojected_invalid: Option<(&'static str, Error)>,
    assets: NoteAssets,
}

impl Reader {
    fn new() -> Self {
        Self {
            ids: HashSet::new(),
            unsupported: None,
            unprojected_invalid: None,
            assets: NoteAssets::new(),
        }
    }

    fn entity_id(&mut self, text: &str) -> Result<Uuid> {
        let id = parse_id(text)?;
        if !self.ids.insert(id) {
            return Err(Error::Invalid("duplicate object ID"));
        }
        Ok(id)
    }

    fn record_asset(&mut self, hash: AssetHash, visible: bool, hidden_ref: HiddenRef) {
        let usage = self.assets.entry(hash).or_default();
        if visible {
            usage.required = true;
        } else {
            usage.hidden_refs.insert(hidden_ref);
        }
    }

    fn record_unprojected_check(&mut self, feature: &'static str, check: Result<()>) {
        self.unsupported.get_or_insert(feature);
        if let Err(err) = check
            && self.unprojected_invalid.is_none()
        {
            self.unprojected_invalid = Some((feature, err));
        }
    }

    fn parse_hidden_by(container: &LoroMap, key: &'static str) -> Result<(bool, BTreeSet<Uuid>)> {
        let mut creation_undone = false;
        let mut hidden_by = BTreeSet::new();
        for (k, value) in child_map(container, key)?
            .get_value()
            .as_map()
            .ok_or(Error::Invalid("visibility masks"))?
            .iter()
        {
            if value != &LoroValue::Bool(true) {
                return Err(Error::Invalid("page visibility mask"));
            }
            if k == "init" {
                creation_undone = true;
            } else {
                hidden_by.insert(parse_id(k)?);
            }
        }
        Ok((creation_undone, hidden_by))
    }

    fn template(&mut self, template: &LoroValue) -> Result<Paper> {
        let paper = Paper::parse(template)?;
        if template != &blank_paper() && template != &legacy_blank_paper_e0() {
            self.unsupported.get_or_insert("canvas template");
        }
        Ok(paper)
    }

    fn unit(
        &mut self,
        page: &LoroMap,
        projection: Projection,
    ) -> Result<Option<(Page, Option<Paper>)>> {
        let fields = page.get_value();
        let unit_id = self.entity_id(string(&fields["unitId"])?)?;
        let (creation_undone, hidden_by) = Self::parse_hidden_by(page, "hiddenBy")?;
        let unit_visible = !creation_undone && hidden_by.is_empty();

        let mut paper = None;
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
                let pdf = PdfSource::new(
                    string(&source["hash"])?,
                    unsigned(&source["pageIndex"])?,
                    [number(x0)?, number(y0)?, number(x1)?, number(y1)?],
                    number(&source["userUnit"])?,
                    Rotation::try_from(integer(&source["rotation"])?)?,
                )?;
                let hash = AssetHash::parse(pdf.hash())?;
                self.record_asset(
                    hash,
                    unit_visible,
                    HiddenRef {
                        unit_id,
                        block_id: None,
                    },
                );
                PageKind::Pdf(pdf)
            }
            "canvasPage" => {
                exact_fields(&fields, CANVAS_PAGE_FIELDS, "canvas page fields")?;
                paper = Some(match projection {
                    Projection::Export => Paper::parse(&fields["template"])?,
                    _ => self.template(&fields["template"])?,
                });
                PageKind::Canvas(Canvas::new(number(&fields["height"])?)?)
            }
            "markdownSection" => {
                let layout = crate::layout::publication(page)?;
                let standalone = page.get("role").is_some();
                if standalone && string(&fields["role"])? != "page" {
                    return Err(Error::Invalid("Markdown role"));
                }
                let expected =
                    SECTION_FIELDS.len() + usize::from(layout.is_some()) + usize::from(standalone);
                if fields.as_map().is_none_or(|m| {
                    m.len() != expected || SECTION_FIELDS.iter().any(|k| !m.contains_key(*k))
                }) {
                    return Err(Error::Invalid("Markdown section fields"));
                }
                let groups = crate::layout::groups(page)?;
                if let Some(layout) = layout {
                    if layout.count as usize > groups.len() {
                        return Err(Error::Invalid("missing layout pages"));
                    }
                    self.record_asset(
                        layout.hash,
                        unit_visible,
                        HiddenRef {
                            unit_id,
                            block_id: None,
                        },
                    );
                }
                for (slot, (index, group)) in groups.into_iter().enumerate() {
                    if slot != index as usize {
                        return Err(Error::Invalid("layout page index"));
                    }
                    for layer in group {
                        exact_fields(
                            &layer.get_value(),
                            &["unitId", "index", "ink"],
                            "chapter layer",
                        )?;
                        self.entity_id(string(&layer.get_value()["unitId"])?)?;
                        let list = ink(&layer)?;
                        if !matches!(projection, Projection::Layout) {
                            for stroke in maps(&list) {
                                self.stroke(&stroke?)?;
                            }
                        }
                    }
                }
                let flow = child_text(page, "flow")?;
                let blocks = child_map(page, "blocks")?;
                // Always enforce global UUIDv7 uniqueness on block keys in core envelope pass.
                let mut block_ids = Vec::new();
                for key in blocks.keys() {
                    block_ids.push((key.to_string(), self.entity_id(&key)?));
                }
                self.validate_markdown_section(unit_id, unit_visible, &flow, &blocks, &block_ids)?;
                return Ok(None);
            }
            _ => return Err(Error::Invalid("page kind")),
        };
        let extra_rotation = Rotation::try_from(integer(&fields["extraRotation"])?)?;
        let mut strokes = Vec::new();
        if !matches!(projection, Projection::Layout) {
            for map in maps(&ink(page)?) {
                if let Some(stroke) = self.stroke(&map?)? {
                    strokes.push(stroke);
                }
            }
        }
        Ok(Some((
            Page {
                unit_id,
                kind,
                extra_rotation,
                hidden_by,
                creation_undone,
                strokes,
            },
            paper,
        )))
    }

    fn validate_markdown_section(
        &mut self,
        unit_id: Uuid,
        section_visible: bool,
        flow: &LoroText,
        blocks: &LoroMap,
        block_ids: &[(String, Uuid)],
    ) -> Result<()> {
        let mut marker_ids = HashSet::new();
        let mut positions = HashSet::new();
        let richtext = flow.get_richtext_value();
        let deltas = richtext
            .as_list()
            .ok_or(Error::Invalid("section flow delta"))?;
        for item in deltas.iter() {
            let map = item.as_map().ok_or(Error::Invalid("flow delta entry"))?;
            let text = string(map.get("insert").ok_or(Error::Invalid("flow insert"))?)?;
            if let Some(attrs_val) = map.get("attributes")
                && !attrs_val.is_null()
            {
                let attrs = attrs_val
                    .as_map()
                    .ok_or(Error::Invalid("flow attributes"))?;
                self.validate_inline_attributes(attrs)?;
                if let Some(value) = attrs.get("moveId").filter(|v| !v.is_null()) {
                    if text != "\u{fffc}" || attrs.get("blockId").is_some_and(|v| !v.is_null()) {
                        return Err(Error::Invalid("move marker"));
                    }
                    positions.insert(self.entity_id(string(value)?)?);
                }
                if let Some(block_id_val) = attrs.get("blockId")
                    && !block_id_val.is_null()
                {
                    if text != "\u{fffc}" {
                        return Err(Error::Invalid("block marker must cover a single U+FFFC"));
                    }
                    let block_id = parse_id(string(block_id_val)?)?;
                    if !marker_ids.insert(block_id) {
                        return Err(Error::Invalid("duplicate block marker in flow"));
                    }
                }
            }
        }

        let mut record_ids = HashSet::with_capacity(block_ids.len());
        for (key, block_id) in block_ids {
            record_ids.insert(*block_id);
            let Some(ValueOrContainer::Container(Container::Map(block))) = blocks.get(key) else {
                return Err(Error::Invalid("section block container"));
            };
            if let Some(position) = block.get_value().as_map().and_then(|m| m.get("position"))
                && !positions.remove(&parse_id(string(position)?)?)
            {
                return Err(Error::Invalid("missing or shared move marker"));
            }
            self.validate_block(unit_id, section_visible, *block_id, &block)?;
        }

        if marker_ids != record_ids {
            return Err(Error::Invalid("block marker and block record mismatch"));
        }
        Ok(())
    }

    fn validate_inline_attributes(&self, attrs: &loro::LoroMapValue) -> Result<()> {
        for (key, val) in attrs.iter() {
            if val.is_null() {
                continue;
            }
            match key.as_str() {
                "blockId" | "moveId" => {
                    parse_id(string(val)?)?;
                }
                "bold" | "italic" | "strikethrough" | "code" | "math" => {
                    if !matches!(val, LoroValue::Bool(_)) {
                        return Err(Error::Invalid("inline bool attribute"));
                    }
                }
                "mdSyntax"
                    if string(val).is_ok_and(|s| {
                        (2..=32).contains(&s.len()) && s.bytes().all(|c| c == b'`')
                    }) =>
                {
                    ()
                }
                "mdSyntax" => choice(
                    val,
                    &["escape", "paren", "adjacentDollar", "adjacentParen"],
                    "inline Markdown syntax",
                )?,
                "highlight" => {
                    unsigned(val)?;
                }
                "link" => {
                    let target = string(val)?;
                    if !is_valid_link_target(target) {
                        return Err(Error::Invalid("inline link target"));
                    }
                }
                _ => return Err(Error::Invalid("unknown inline attribute")),
            }
        }
        Ok(())
    }

    fn validate_block(
        &mut self,
        unit_id: Uuid,
        section_visible: bool,
        block_id: Uuid,
        block: &LoroMap,
    ) -> Result<()> {
        let fields = block.get_value();
        let (creation_undone, hidden_by) = Self::parse_hidden_by(block, "hiddenBy")?;
        let block_visible = section_visible && !creation_undone && hidden_by.is_empty();

        match string(&fields["kind"])? {
            "textBlock" => {
                let map = fields.as_map().ok_or(Error::Invalid("textBlock"))?;
                for key in map.keys() {
                    if !matches!(key.as_str(), "kind" | "hiddenBy" | "style" | "checked") {
                        return Err(Error::Invalid("textBlock fields"));
                    }
                }
                if !map.contains_key("style") {
                    return Err(Error::Invalid("textBlock style"));
                }
                if let Some(checked) = map.get("checked")
                    && !matches!(checked, LoroValue::Bool(_))
                {
                    return Err(Error::Invalid("textBlock checked"));
                }
                validate_text_block_style(&fields["style"])?;
            }
            "codeBlock" => {
                exact_fields(
                    &fields,
                    if let Some(fence) = fields.as_map().and_then(|m| m.get("fence")) {
                        if !crate::markdown::source::valid_fence(string(fence)?) {
                            return Err(Error::Invalid("code fence"));
                        }
                        &["kind", "hiddenBy", "language", "code", "fence"]
                    } else {
                        &["kind", "hiddenBy", "language", "code"]
                    },
                    "codeBlock fields",
                )?;
                string(&fields["language"])?;
                child_text(block, "code")?;
            }
            "mathBlock" => {
                if let Some(delimiter) = fields.as_map().and_then(|m| m.get("delimiter")) {
                    exact_fields(
                        &fields,
                        &["kind", "hiddenBy", "latex", "delimiter"],
                        "mathBlock fields",
                    )?;
                    choice(delimiter, &["brackets"], "display math delimiter")?;
                } else {
                    exact_fields(&fields, &["kind", "hiddenBy", "latex"], "mathBlock fields")?;
                }
                child_text(block, "latex")?;
            }
            "imageBlock" => {
                exact_fields(
                    &fields,
                    if fields.as_map().is_some_and(|m| m.contains_key("position")) {
                        &[
                            "kind",
                            "hiddenBy",
                            "source",
                            "widthRatio",
                            "alt",
                            "position",
                        ]
                    } else {
                        &["kind", "hiddenBy", "source", "widthRatio", "alt"]
                    },
                    "imageBlock fields",
                )?;
                let source = &fields["source"];
                exact_fields(source, &["hash", "width", "height"], "imageBlock source")?;
                let hash = AssetHash::parse(string(&source["hash"])?)?;
                let w = unsigned(&source["width"])?;
                let h = unsigned(&source["height"])?;
                crate::media::check_dimensions(w, h)?;
                let ratio = number(&fields["widthRatio"])?;
                if !(0.1..=1.0).contains(&ratio) {
                    return Err(Error::Invalid("imageBlock widthRatio"));
                }
                child_text(block, "alt")?;
                self.record_asset(
                    hash,
                    block_visible,
                    HiddenRef {
                        unit_id,
                        block_id: Some(block_id),
                    },
                );
            }
            "inkBlock" => {
                exact_fields(
                    &fields,
                    if fields.as_map().is_some_and(|m| m.contains_key("position")) {
                        &["kind", "hiddenBy", "height", "template", "ink", "position"]
                    } else {
                        &["kind", "hiddenBy", "height", "template", "ink"]
                    },
                    "inkBlock fields",
                )?;
                let height = number(&fields["height"])?;
                if !(0.15..=4.0).contains(&height) {
                    return Err(Error::Invalid("inkBlock height"));
                }
                self.template(&fields["template"])?;
                for map in maps(&ink(block)?) {
                    self.stroke(&map?)?;
                }
            }
            _ => return Err(Error::Invalid("block kind")),
        }
        Ok(())
    }

    fn validate_outline(&mut self, tree: &LoroTree) -> Result<()> {
        let nodes = tree.get_nodes(true);
        if !nodes.is_empty() {
            self.unsupported.get_or_insert("outline bookmarks");
        }
        for node in nodes {
            if matches!(node.parent, TreeParentId::Deleted | TreeParentId::Unexist) {
                return Err(Error::Invalid("deleted outline node"));
            }
            let meta = tree.get_meta(node.id)?;
            let fields = meta.get_value();
            exact_fields(&fields, OUTLINE_NODE_FIELDS, "outline node fields")?;
            let _bookmark_id = self.entity_id(string(&fields["bookmarkId"])?)?;
            Self::parse_hidden_by(&meta, "hiddenBy")?;
            string(&fields["title"])?;
            outline_target(&fields["target"])?;
        }
        Ok(())
    }

    fn pen(&mut self, fields: &LoroValue) -> Result<Pen> {
        let style = &fields["brush"];
        exact_fields(style, BRUSH_FIELDS, "brush fields")?;
        choice(
            &style["tip"],
            &["freehand", "uniform", "chisel"],
            "brush tip",
        )?;
        let multiply = match string(&style["blend"])? {
            "normal" => false,
            "multiply" => true,
            _ => return Err(Error::Invalid("brush blend")),
        };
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
        if style != &brush(thinning, multiply) {
            self.unsupported.get_or_insert("brush parameters");
        }
        let mut pen = Pen::new(
            unsigned(&fields["color"])?,
            number(&fields["width"])? as f32,
            thinning as f32,
        )?;
        pen.multiply = multiply;
        Ok(pen)
    }

    fn stroke(&mut self, stroke: &LoroMap) -> Result<Option<Stroke>> {
        let fields = stroke.get_value();
        exact_fields(&fields, STROKE_FIELDS, "stroke fields")?;
        let object_id = self.entity_id(string(&fields["objectId"])?)?;
        let mut pen = self.pen(&fields)?;
        let (scale, angle, tx, ty) = parse_transform(&fields["transform"])?;
        let fill = unsigned(&fields["fill"])?;
        let erased = child_map(stroke, "erasedSpans")?;
        if matches!(
            string(&fields["geometry"]["kind"])?,
            "line" | "arrow" | "polyline" | "polygon" | "rectangle" | "ellipse" | "arc"
        ) {
            let check =
                validate_shape_geometry(&fields["geometry"], &fields["brush"], fill, &erased);
            self.record_unprojected_check("geometric shape", check);
            return Ok(None);
        }
        let points = points(&fields)?;
        if fill != 0 {
            return Err(Error::Invalid("freehand fill"));
        }
        let masks = read_masks(&erased, &points)?;
        let projection = if (scale, angle, tx, ty) == (1., 0., 0., 0.) {
            None
        } else {
            // Projected f64 coordinates enter the chapter hash on both native and WASM.
            let (sin, cos) = libm::sincos(angle);
            let projection = crate::model::Projection {
                cos: scale * cos,
                sin: scale * sin,
                tx,
                ty,
            };
            // A valid replica can exceed the f32 range of the Android display interface.
            if points
                .iter()
                .any(|p| projection.apply(p).iter().any(|&v| !(v as f32).is_finite()))
            {
                self.unsupported.get_or_insert("stroke transform range");
                return Ok(None);
            }
            pen.scale_width(scale);
            Some(projection)
        };
        if masks.replaced {
            self.unsupported.get_or_insert("geometry correction");
        }
        Ok(Some(Stroke {
            projection,
            object_id,
            erased_by: masks.whole,
            partial_erases: masks.partial,
            split_by: masks.split_whole,
            partial_splits: masks.split_partial,
            creation_undone: masks.init,
            points,
            pen,
        }))
    }
}

pub(crate) fn is_valid_link_target(target: &str) -> bool {
    if let Some(id_str) = target.strip_prefix("#unit:") {
        parse_id(id_str).is_ok()
    } else if let Some(id_str) = target.strip_prefix("#block:") {
        parse_id(id_str).is_ok()
    } else {
        is_external_link(target)
    }
}

/// Supported document link schemes, independent of a reader's launch policy.
pub fn is_external_link(target: &str) -> bool {
    target.starts_with("https://") || target.starts_with("http://") || target.starts_with("mailto:")
}

fn validate_text_block_style(style: &LoroValue) -> Result<()> {
    let map = style.as_map().ok_or(Error::Invalid("textBlock style"))?;
    match string(
        map.get("type")
            .ok_or(Error::Invalid("textBlock style type"))?,
    )? {
        "heading" => {
            exact_fields(style, &["type", "level"], "heading style")?;
            let level = integer(&style["level"])?;
            if !(1..=6).contains(&level) {
                return Err(Error::Invalid("heading level"));
            }
        }
        "paragraph" => {
            exact_fields(style, &["type", "quoteDepth"], "paragraph style")?;
            if integer(&style["quoteDepth"])? < 0 {
                return Err(Error::Invalid("quoteDepth"));
            }
        }
        "listItem" => {
            for key in map.keys() {
                if !matches!(key.as_str(), "type" | "listKind" | "depth" | "start") {
                    return Err(Error::Invalid("listItem style fields"));
                }
            }
            choice(
                map.get("listKind").ok_or(Error::Invalid("listKind"))?,
                &["bullet", "ordered", "task"],
                "listKind",
            )?;
            if integer(map.get("depth").ok_or(Error::Invalid("list depth"))?)? < 0 {
                return Err(Error::Invalid("list depth"));
            }
            if let Some(start) = map.get("start")
                && !start.is_null()
                && integer(start)? < 0
            {
                return Err(Error::Invalid("ordered list start"));
            }
        }
        _ => return Err(Error::Invalid("textBlock style type")),
    }
    Ok(())
}

fn outline_target(target: &LoroValue) -> Result<BookmarkTarget> {
    if target.is_null() {
        return Ok(BookmarkTarget::Group);
    }
    let map = target.as_map().ok_or(Error::Invalid("outline target"))?;
    if map.is_empty()
        || (map.len() == 1
            && map
                .get("kind")
                .and_then(|v| v.as_string())
                .is_some_and(|s| s.as_str() == "group"))
    {
        return Ok(BookmarkTarget::Group);
    }
    let unit_val = map.get("unitId").ok_or(Error::Invalid("outline unitId"))?;
    let unit = parse_id(string(unit_val)?)?;
    let mut target = BookmarkTarget::Unit(unit, None);
    for (k, v) in map.iter() {
        match k.as_str() {
            "unitId" => {}
            "blockId" => {
                if map.contains_key("point") {
                    return Err(Error::Invalid("outline target"));
                }
                target = BookmarkTarget::Block(unit, parse_id(string(v)?)?);
            }
            "point" => {
                if !v.is_null() {
                    target =
                        BookmarkTarget::Unit(unit, Some(validate_point_2d(v, "outline point")?));
                }
            }
            _ => return Err(Error::Invalid("outline target field")),
        }
    }
    Ok(target)
}

fn validate_point_2d(value: &LoroValue, label: &'static str) -> Result<(f64, f64)> {
    let coords = value.as_list().ok_or(Error::Invalid(label))?;
    let [x, y] = coords.as_slice() else {
        return Err(Error::Invalid(label));
    };
    Ok((number(x)?, number(y)?))
}

fn validate_vertex_list(value: &LoroValue, min_len: usize) -> Result<usize> {
    let pts = value.as_list().ok_or(Error::Invalid("shape vertices"))?;
    if pts.len() < min_len {
        return Err(Error::Invalid("shape vertex count"));
    }
    for pt in pts.iter() {
        validate_point_2d(pt, "shape vertex")?;
    }
    Ok(pts.len())
}

fn validate_shape_geometry(
    geometry: &LoroValue,
    brush_val: &LoroValue,
    fill: u32,
    erased: &LoroMap,
) -> Result<()> {
    // `docs/ink_engine.md` §184: geometric shapes always use uniform-width borders.
    if string(&brush_val["tip"])? != "uniform" {
        return Err(Error::Invalid("shape brush tip must be uniform"));
    }

    let kind = string(&geometry["kind"])?;
    let (domain_max, is_closed) = match kind {
        "line" => {
            exact_fields(geometry, &["kind", "start", "end"], "line geometry")?;
            validate_point_2d(&geometry["start"], "line start")?;
            validate_point_2d(&geometry["end"], "line end")?;
            (1.0, false)
        }
        "arrow" => {
            exact_fields(
                geometry,
                &["kind", "start", "end", "headStart", "headEnd", "wingScale"],
                "arrow geometry",
            )?;
            validate_point_2d(&geometry["start"], "arrow start")?;
            validate_point_2d(&geometry["end"], "arrow end")?;
            for head in ["headStart", "headEnd"] {
                choice(
                    &geometry[head],
                    &["none", "arrow", "triangle", "bar", "circle"],
                    "arrow head style",
                )?;
            }
            if number(&geometry["wingScale"])? <= 0.0 {
                return Err(Error::Invalid("arrow wingScale"));
            }
            (1.0, false)
        }
        "polyline" => {
            exact_fields(geometry, &["kind", "vertices"], "polyline geometry")?;
            let count = validate_vertex_list(&geometry["vertices"], 2)?;
            ((count - 1) as f64, false)
        }
        "polygon" => {
            exact_fields(geometry, &["kind", "vertices"], "polygon geometry")?;
            let count = validate_vertex_list(&geometry["vertices"], 3)?;
            (count as f64, true)
        }
        "rectangle" => {
            exact_fields(
                geometry,
                &[
                    "kind",
                    "center",
                    "halfWidth",
                    "halfHeight",
                    "angle",
                    "cornerRadius",
                ],
                "rectangle geometry",
            )?;
            validate_point_2d(&geometry["center"], "rectangle center")?;
            let hw = number(&geometry["halfWidth"])?;
            let hh = number(&geometry["halfHeight"])?;
            let _angle = number(&geometry["angle"])?;
            let radius = number(&geometry["cornerRadius"])?;
            if hw <= 0.0 || hh <= 0.0 || radius < 0.0 || radius > hw.min(hh) {
                return Err(Error::Invalid("rectangle dimensions"));
            }
            (8.0, true)
        }
        "ellipse" => {
            exact_fields(
                geometry,
                &["kind", "center", "rx", "ry", "angle"],
                "ellipse geometry",
            )?;
            validate_point_2d(&geometry["center"], "ellipse center")?;
            let rx = number(&geometry["rx"])?;
            let ry = number(&geometry["ry"])?;
            let _angle = number(&geometry["angle"])?;
            if rx <= 0.0 || ry <= 0.0 {
                return Err(Error::Invalid("ellipse semi-axes"));
            }
            (std::f64::consts::TAU, true)
        }
        "arc" => {
            exact_fields(
                geometry,
                &[
                    "kind",
                    "center",
                    "rx",
                    "ry",
                    "angle",
                    "startAngle",
                    "sweepAngle",
                ],
                "arc geometry",
            )?;
            validate_point_2d(&geometry["center"], "arc center")?;
            let rx = number(&geometry["rx"])?;
            let ry = number(&geometry["ry"])?;
            let _angle = number(&geometry["angle"])?;
            let _start = number(&geometry["startAngle"])?;
            let sweep = number(&geometry["sweepAngle"])?;
            if rx <= 0.0 || ry <= 0.0 || sweep == 0.0 || sweep.abs() > std::f64::consts::TAU {
                return Err(Error::Invalid("arc parameters"));
            }
            (1.0, false)
        }
        _ => return Err(Error::Invalid("shape geometry kind")),
    };

    if !is_closed && fill != 0 {
        return Err(Error::Invalid("open shape cannot have fill"));
    }

    for (key, value) in erased
        .get_value()
        .as_map()
        .ok_or(Error::Invalid("visibility masks"))?
        .iter()
    {
        let ranges = read_ranges(value, Some(domain_max))?;
        let full = ranges
            == [InkRange {
                start: 0.0,
                end: domain_max,
            }];
        if key == "init" {
            if !full {
                return Err(Error::Invalid("whole-stroke mask"));
            }
        } else if let Some(target) = key.strip_prefix("replaced:") {
            parse_id(target)?;
            if !full {
                return Err(Error::Invalid("whole-stroke mask"));
            }
        } else if let Some(target) = key.strip_prefix("split:") {
            parse_id(target)?;
        } else {
            parse_id(key)?;
        }
    }
    Ok(())
}

pub fn page_for_ink(page: &LoroMap) -> Result<Page> {
    let mut reader = Reader::new();
    let result = reader.unit(page, Projection::Client)?.map(|(p, _)| p);
    if let Some((feature, _)) = reader.unprojected_invalid {
        return Err(Error::UnsupportedFeature(feature));
    }
    if let Some(feature) = reader.unsupported {
        return Err(Error::UnsupportedFeature(feature));
    }
    result.ok_or(Error::UnsupportedFeature("ink page"))
}

pub(crate) fn block_strokes(block: &LoroMap) -> Result<Vec<Stroke>> {
    let mut reader = Reader::new();
    let mut strokes = Vec::new();
    for map in maps(&ink(block)?) {
        if let Some(stroke) = reader.stroke(&map?)? {
            strokes.push(stroke);
        }
    }
    if let Some(feature) = reader.unsupported {
        return Err(Error::UnsupportedFeature(feature));
    }
    Ok(strokes)
}

pub fn history_stroke(
    doc: &LoroDoc,
    container: &ContainerID,
    chapter_layers: &mut std::collections::HashMap<ContainerID, LoroMap>,
) -> Result<Option<(Uuid, Stroke)>> {
    let Some(path) = doc.get_path_to_container(container) else {
        return Ok(None);
    };
    let (page, stroke, key) = match path.as_slice() {
        [_, (page, _), _, (stroke, _), (_, Index::Key(key))] => (page, stroke, key.as_str()),
        [_, (page, _), (_, Index::Key(ink)), (stroke, _)] if ink.as_str() == "ink" => {
            (page, stroke, "stroke")
        }
        [
            _,
            (unit, _),
            (_, Index::Key(layers)),
            (layer, _),
            _,
            (stroke, _),
            (_, Index::Key(key)),
        ] if layers.as_str() == "layers" => {
            let first = resolve_history_layer(doc, unit, layer, chapter_layers)?;
            return history_update(doc, first, stroke, key.as_str());
        }
        [
            _,
            (unit, _),
            (_, Index::Key(layers)),
            (layer, _),
            (_, Index::Key(ink)),
            (stroke, _),
        ] if layers.as_str() == "layers" && ink.as_str() == "ink" => {
            let first = resolve_history_layer(doc, unit, layer, chapter_layers)?;
            return history_update(doc, first, stroke, "stroke");
        }
        _ => return Ok(None),
    };
    let Some(Container::Map(page)) = doc.get_container(page.clone()) else {
        return Err(Error::Invalid("history page"));
    };
    history_update(doc, page, stroke, key)
}
fn resolve_history_layer(
    doc: &LoroDoc,
    unit: &ContainerID,
    layer: &ContainerID,
    chapter_layers: &mut std::collections::HashMap<ContainerID, LoroMap>,
) -> Result<LoroMap> {
    if !chapter_layers.contains_key(layer) {
        let Some(Container::Map(parent)) = doc.get_container(unit.clone()) else {
            return Err(Error::Invalid("history section"));
        };
        for group in crate::layout::groups(&parent)?.into_values() {
            for item in &group {
                chapter_layers.insert(item.id(), group[0].clone());
            }
        }
    }
    chapter_layers
        .get(layer)
        .ok_or(Error::Invalid("history layer"))
        .cloned()
}
fn history_update(
    doc: &LoroDoc,
    page: LoroMap,
    stroke: &ContainerID,
    key: &str,
) -> Result<Option<(Uuid, Stroke)>> {
    if key != "erasedSpans" && key != "stroke" {
        return Ok(None);
    }
    let Some(Container::Map(stroke)) = doc.get_container(stroke.clone()) else {
        return Err(Error::Invalid("history stroke"));
    };
    let stroke = Reader::new()
        .stroke(&stroke)?
        .ok_or(Error::UnsupportedFeature("history stroke"))?;
    Ok(Some((id(&page, "unitId")?, stroke)))
}

/// Single-pass inspection of a `schemaVersion = 1` note document, shared by
/// `NoteReplica` (full v1 validation) and `NoteDoc` (client editing view projection).
pub fn inspect(doc: &LoroDoc) -> Result<InspectedNote> {
    inspect_units(doc, true)
}

/// Only for an already validated client session. Imports always use `inspect`.
pub fn page_layout(doc: &LoroDoc) -> Result<NoteView> {
    let (_, _, view) = inspect_units(doc, false)?.into_client_view()?;
    Ok(view)
}

fn inspect_units(doc: &LoroDoc, with_ink: bool) -> Result<InspectedNote> {
    let fields = doc.get_map("meta").get_value();
    exact_fields(&fields, META_FIELDS, "note meta")?;
    let version = integer(&fields["schemaVersion"])?;
    if version != SCHEMA_VERSION {
        return Err(Error::UnsupportedSchema(version));
    }
    let mut reader = Reader::new();
    reader.template(&fields["defaultTemplate"])?;
    let default_canvas = Canvas::new(number(&fields["defaultPageHeight"])?)?;
    let doc_id = reader.entity_id(string(&fields["docId"])?)?;
    let mut pages = Vec::new();
    for map in maps(&doc.get_movable_list("units")) {
        if let Some((page, _)) = reader.unit(
            &map?,
            if with_ink {
                Projection::Client
            } else {
                Projection::Layout
            },
        )? {
            pages.push(page);
        }
    }
    reader.validate_outline(&doc.get_tree("outline"))?;
    Ok(InspectedNote {
        doc_id,
        default_canvas,
        pages,
        assets: reader.assets,
        unsupported: reader.unsupported,
        unprojected_invalid: reader.unprojected_invalid,
    })
}

pub fn validate_replica(doc: &LoroDoc) -> Result<(Uuid, NoteAssets)> {
    inspect(doc)?.into_replica()
}

/// Lightweight asset-reference refresh for local unit/page mutations on an already-validated
/// document: inspects only unit headers and Markdown image blocks, skipping all `ink` stroke lists.
pub fn extract_note_assets(doc: &LoroDoc) -> Result<NoteAssets> {
    collect_assets(doc, AssetUse::Sync)
}

#[derive(Clone, Copy)]
pub enum ExportFormat {
    Pdf,
    MarkdownZip,
}
enum AssetUse {
    Sync,
    Export(ExportFormat),
}
fn collect_assets(doc: &LoroDoc, purpose: AssetUse) -> Result<NoteAssets> {
    let mut assets = NoteAssets::new();
    for unit_res in maps(&doc.get_movable_list("units")) {
        let unit = unit_res?;
        let unit_id = id(&unit, "unitId")?;
        let unit_visible = child_map(&unit, "hiddenBy")?.is_empty();
        if matches!(purpose, AssetUse::Export(_)) && !unit_visible {
            continue;
        }
        let fields = unit.get_value();
        match string(&fields["kind"])? {
            "pdfPage" => {
                let hash = AssetHash::parse(string(&fields["source"]["hash"])?)?;
                let usage = assets.entry(hash).or_default();
                if unit_visible {
                    usage.required = true;
                } else {
                    usage.hidden_refs.insert(HiddenRef {
                        unit_id,
                        block_id: None,
                    });
                }
            }
            "markdownSection" => {
                if let Some(layout) = crate::layout::publication(&unit)?
                    && match purpose {
                        AssetUse::Sync => true,
                        AssetUse::Export(ExportFormat::Pdf) => false,
                        AssetUse::Export(ExportFormat::MarkdownZip) => {
                            crate::layout::has_published_ink(&unit, &layout)?
                                && layout.matches(&crate::markdown::project_section(
                                    &unit, unit_id, false,
                                )?)
                        }
                    }
                {
                    let usage = assets.entry(layout.hash).or_default();
                    if unit_visible {
                        usage.required = true;
                    } else {
                        usage.hidden_refs.insert(HiddenRef {
                            unit_id,
                            block_id: None,
                        });
                    }
                }
                let blocks = child_map(&unit, "blocks")?;
                for key in blocks.keys() {
                    let Some(ValueOrContainer::Container(Container::Map(block))) = blocks.get(&key)
                    else {
                        return Err(Error::Invalid("section block container"));
                    };
                    let bfields = block.get_value();
                    if string(&bfields["kind"])? == "imageBlock" {
                        let block_id = parse_id(&key)?;
                        let hash = AssetHash::parse(string(&bfields["source"]["hash"])?)?;
                        let block_visible =
                            unit_visible && child_map(&block, "hiddenBy")?.is_empty();
                        if matches!(purpose, AssetUse::Export(_)) && !block_visible {
                            continue;
                        }
                        let usage = assets.entry(hash).or_default();
                        if block_visible {
                            usage.required = true;
                        } else {
                            usage.hidden_refs.insert(HiddenRef {
                                unit_id,
                                block_id: Some(block_id),
                            });
                        }
                    }
                }
            }
            "canvasPage" => {}
            _ => return Err(Error::Invalid("page kind")),
        }
    }
    Ok(assets)
}

/// Returns `true` if `container` is a `units` list or a unit/block `hiddenBy` map whose mutation
/// could alter `NoteAssets` (as opposed to an `ink` / `erasedSpans` container).
pub fn container_may_affect_assets(doc: &LoroDoc, container: &ContainerID) -> bool {
    match doc.get_path_to_container(container).as_deref() {
        Some([(_, Index::Key(root)), ..]) if root.as_str() == "units" => {
            !matches!(
                doc.get_path_to_container(container).as_deref(),
                Some([.., (_, Index::Key(k))])
                    if matches!(k.as_str(), "ink" | "erasedSpans")
            ) && !matches!(
                doc.get_path_to_container(container).as_deref(),
                Some([.., (_, Index::Key(ink)), (_, Index::Seq(_)), (_, Index::Key(_))])
                    if ink.as_str() == "ink"
            )
        }
        _ => false,
    }
}

pub fn view(doc: &LoroDoc) -> Result<NoteView> {
    let (_, _, view) = inspect(doc)?.into_client_view()?;
    Ok(view)
}

#[derive(Default)]
pub struct Masks {
    init: bool,
    replaced: bool,
    whole: BTreeSet<Uuid>,
    partial: BTreeMap<Uuid, Vec<InkRange>>,
    split_whole: BTreeSet<Uuid>,
    split_partial: BTreeMap<Uuid, Vec<InkRange>>,
}

impl Masks {
    pub fn visible_ranges(&self, end: f64) -> Vec<InkRange> {
        if self.init || self.replaced || !self.whole.is_empty() || !self.split_whole.is_empty() {
            return Vec::new();
        }
        crate::model::visible_ranges_combined(&self.partial, &self.split_partial, end)
    }
}

pub fn read_masks(map: &LoroMap, points: &Points) -> Result<Masks> {
    let mut masks = Masks::default();
    let end = domain_end(points);
    for (key, value) in map
        .get_value()
        .as_map()
        .ok_or(Error::Invalid("visibility masks"))?
        .iter()
    {
        let ranges = read_ranges(value, Some(end))?;
        let full = ranges == [InkRange { start: 0.0, end }];
        if !full && (points.iter().len() == 1 || key == "init" || key.starts_with("replaced:")) {
            return Err(Error::Invalid("whole-stroke mask"));
        }
        if key == "init" {
            masks.init = true;
        } else if let Some(target) = key.strip_prefix("replaced:") {
            parse_id(target)?;
            masks.replaced = true;
        } else if let Some(target) = key.strip_prefix("split:") {
            let target_id = parse_id(target)?;
            if full || points.is_dot() {
                masks.split_whole.insert(target_id);
            } else {
                masks.split_partial.insert(target_id, ranges);
            }
        } else if full || points.is_dot() {
            // Earlier writers could save a partial range on a stationary multi-sample tap.
            masks.whole.insert(parse_id(key)?);
        } else {
            masks.partial.insert(parse_id(key)?, ranges);
        }
    }
    Ok(masks)
}

pub fn encode_ranges(points: &Points, ranges: Vec<InkRange>) -> Result<LoroValue> {
    let end = domain_end(points);
    if ranges.is_empty()
        || ranges
            .iter()
            .any(|r| !(0.0 <= r.start && r.start < r.end && r.end <= end))
    {
        return Err(Error::Invalid("erasure range"));
    }
    if points.is_dot() {
        return Ok(full_span(points));
    }
    Ok(InkRange::union(ranges)
        .into_iter()
        .map(|r| loro_value!({"start":r.start,"end":r.end}))
        .collect::<Vec<_>>()
        .into())
}
