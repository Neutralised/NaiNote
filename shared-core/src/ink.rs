//! Erase against the geometry at pointer down. Batches only extend the raw
//! centreline hits. Round-cap compensation never feeds back into hit testing.
use crate::{Error, InkPoint, InkRange, Page, PageKind, Points, Result, Stroke, Uuid};
use std::collections::{BTreeMap, BTreeSet};

#[derive(Clone, Debug, PartialEq)]
pub struct SelectedStroke {
    pub object_id: Uuid,
    pub spans: Vec<InkRange>,
    /// 0-based indices of `spans` within the stroke's current `visible_ranges()`.
    pub indices: Vec<usize>,
    pub whole: bool,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct LassoSelection {
    pub items: Vec<SelectedStroke>,
    pub bounds: Option<[f64; 4]>,
}

impl LassoSelection {
    pub fn object_ids(&self) -> Vec<Uuid> {
        self.items.iter().map(|item| item.object_id).collect()
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct TranslatedStroke {
    pub stroke: Stroke,
    /// When newly created by splitting a stroke, the immediately preceding object ID in the layer.
    pub after_id: Option<Uuid>,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct TranslateResult {
    pub strokes: Vec<TranslatedStroke>,
    pub selection: LassoSelection,
}

/// Clamp a page-space translation so the selection stays within `[0, 1] x [0, page_height]`.
/// When a selection is wider/taller than the page, allow sliding across the page without losing it.
pub(crate) fn clamp_translation(bounds: [f64; 4], page_height: f64, dx: f64, dy: f64) -> [f64; 2] {
    let [min_x, min_y, max_x, max_y] = bounds;
    let lo_x = (-min_x).min(1.0 - max_x);
    let hi_x = (-min_x).max(1.0 - max_x);
    let lo_y = (-min_y).min(page_height - max_y);
    let hi_y = (-min_y).max(page_height - max_y);
    [dx.clamp(lo_x, hi_x), dy.clamp(lo_y, hi_y)]
}

fn point_in_polygon(p: [f64; 2], poly: &[[f64; 2]]) -> bool {
    let [px, py] = p;
    let mut inside = false;
    let n = poly.len();
    let mut j = n - 1;
    for i in 0..n {
        let [xi, yi] = poly[i];
        let [xj, yj] = poly[j];
        if (yi > py) != (yj > py) {
            let x_int = xi + (py - yi) * (xj - xi) / (yj - yi);
            if px < x_int {
                inside = !inside;
            }
        }
        j = i;
    }
    inside
}

fn segment_inside_length(a: [f64; 2], b: [f64; 2], poly: &[[f64; 2]]) -> f64 {
    let dx = b[0] - a[0];
    let dy = b[1] - a[1];
    let len = dx.hypot(dy);
    if len == 0.0 {
        return 0.0;
    }
    let mut ts = Vec::with_capacity(8);
    ts.push(0.0);
    ts.push(1.0);
    let n = poly.len();
    let mut j = n - 1;
    for i in 0..n {
        let c = poly[j];
        let d = poly[i];
        let ex = d[0] - c[0];
        let ey = d[1] - c[1];
        let denom = dx * ey - dy * ex;
        let acx = c[0] - a[0];
        let acy = c[1] - a[1];
        if denom.abs() > 1e-12 {
            let t = (acx * ey - acy * ex) / denom;
            let u = (acx * dy - acy * dx) / denom;
            if t > 1e-12 && t < 1.0 - 1e-12 && u >= -1e-12 && u <= 1.0 + 1e-12 {
                ts.push(t);
            }
        }
        j = i;
    }
    ts.sort_by(f64::total_cmp);
    let mut inside = 0.0;
    for pair in ts.windows(2) {
        let (t0, t1) = (pair[0], pair[1]);
        if t1 - t0 <= 1e-12 {
            continue;
        }
        let tm = 0.5 * (t0 + t1);
        if point_in_polygon([a[0] + dx * tm, a[1] + dy * tm], poly) {
            inside += (t1 - t0) * len;
        }
    }
    inside
}

pub(crate) fn accumulate_span_bounds(
    bounds: &mut Option<[f64; 4]>,
    stroke: &Stroke,
    span: InkRange,
) {
    for v in stroke.path(span) {
        let b = [v.x - v.r, v.y - v.r, v.x + v.r, v.y + v.r];
        *bounds = Some(match *bounds {
            None => b,
            Some([l, t, r, bot]) => [l.min(b[0]), t.min(b[1]), r.max(b[2]), bot.max(b[3])],
        });
    }
}

/// Select visible stroke components whose centreline lies at least 50% inside the
/// closed lasso polygon (single points test their centre).
pub fn lasso_select(page: &Page, polygon: &[[f64; 2]]) -> Result<LassoSelection> {
    if polygon
        .iter()
        .any(|p| !p[0].is_finite() || !p[1].is_finite())
    {
        return Err(Error::Invalid("lasso polygon"));
    }
    if polygon.len() < 3 {
        return Ok(LassoSelection::default());
    }
    let mut items = Vec::new();
    let mut bounds = None;
    for stroke in &page.strokes {
        let visible = stroke.visible_ranges();
        if visible.is_empty() {
            continue;
        }
        let mut hit_spans = Vec::new();
        let mut hit_indices = Vec::new();
        for (idx, &span) in visible.iter().enumerate() {
            let path = stroke.path(span);
            let mut total_len = 0.0;
            let mut inside_len = 0.0;
            let first_pt = path.first().map(|first| [first.x, first.y]);
            for seg in path.windows(2) {
                let a = [seg[0].x, seg[0].y];
                let b = [seg[1].x, seg[1].y];
                let len = (b[0] - a[0]).hypot(b[1] - a[1]);
                total_len += len;
                if len > 0.0 {
                    inside_len += segment_inside_length(a, b, polygon);
                }
            }
            let hit = if total_len == 0.0 {
                first_pt.is_some_and(|pt| point_in_polygon(pt, polygon))
            } else {
                inside_len * 2.0 >= total_len - 1e-12
            };
            if hit {
                hit_spans.push(span);
                hit_indices.push(idx);
            }
        }
        if !hit_spans.is_empty() {
            let whole = hit_spans.len() == visible.len();
            for &span in &hit_spans {
                accumulate_span_bounds(&mut bounds, stroke, span);
            }
            items.push(SelectedStroke {
                object_id: stroke.object_id,
                spans: hit_spans,
                indices: hit_indices,
                whole,
            });
        }
    }
    Ok(LassoSelection { items, bounds })
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum EraseFilter {
    #[default]
    All,
    NormalOnly,
    MultiplyOnly,
}

impl EraseFilter {
    pub fn matches(self, stroke: &Stroke) -> bool {
        match self {
            Self::All => true,
            Self::NormalOnly => !stroke.pen.multiply,
            Self::MultiplyOnly => stroke.pen.multiply,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Eraser {
    pub partial: bool,
    pub filter: EraseFilter,
}

impl Eraser {
    pub const WHOLE: Self = Self {
        partial: false,
        filter: EraseFilter::All,
    };
    pub const PARTIAL: Self = Self {
        partial: true,
        filter: EraseFilter::All,
    };
}

/// A drawing delta refers to samples the renderer already owns.
#[derive(Debug, PartialEq)]
pub struct InkUpdate {
    pub unit_id: Uuid,
    pub object_id: Uuid,
    pub visible: Vec<InkRange>,
}

#[derive(Clone, Copy)]
struct Vertex {
    x: f64,
    y: f64,
    r: f64,
    t: f64,
}

impl Vertex {
    fn sample(p: InkPoint, t: usize, stroke: &Stroke) -> Self {
        let [x, y] = stroke.page_point(p);
        let pen = stroke.pen;
        let d = pen.width().clamp(0.00001, 1.)
            * (1. + pen.thinning() * (2. * p.pressure - 1.)).clamp(0.08, 2.);
        Self {
            x,
            y,
            r: f64::from(d) / 2.,
            t: t as f64,
        }
    }

    fn at(self, b: Self, t: f64) -> Self {
        let f = (t - self.t) / (b.t - self.t);
        let mix = |x, y| x + (y - x) * f;
        Self {
            x: mix(self.x, b.x),
            y: mix(self.y, b.y),
            r: mix(self.r, b.r),
            t,
        }
    }
}

struct Part {
    id: Uuid,
    span: InkRange,
    path: Vec<Vertex>,
    bounds: [f64; 4],
    raw: Vec<InkRange>,
}

impl Stroke {
    fn path(&self, span: InkRange) -> Vec<Vertex> {
        let first = span.start.floor() as usize;
        let last = span.end.ceil() as usize;
        let vertices = self
            .points
            .iter()
            .enumerate()
            .skip(first)
            .take(last - first + 1)
            .map(|(i, p)| Vertex::sample(p, i, self));
        // Keep the original parameter domain for masks, but test a stationary
        // press as one disk even when the device delivered many pressure samples.
        let mut path: Vec<_> = if span.start == 0. && self.points.is_dot() {
            vertices
                .max_by(|a, b| a.r.total_cmp(&b.r))
                .into_iter()
                .collect()
        } else {
            vertices.collect()
        };
        if path.len() > 1 {
            let n = path.len() - 1;
            // Compute both endpoints before replacing either one. The entire
            // visible component may lie inside one original sample interval.
            let start = path[0].at(path[1], span.start);
            path[n] = path[n - 1].at(path[n], span.end);
            path[0] = start;
        }
        path
    }

    /// Each component is a sweep of round tips [u, v, radius] in page units.
    /// Blend all components of the stroke in one nonzero-winding fill.
    pub fn visible_paths(&self) -> impl Iterator<Item = Vec<[f64; 3]>> + '_ {
        self.paths_for(self.visible_ranges())
    }

    /// Project the visible intervals supplied by an InkUpdate for this stroke.
    pub fn paths_for<'a>(
        &'a self,
        ranges: impl IntoIterator<Item = InkRange> + 'a,
    ) -> impl Iterator<Item = Vec<[f64; 3]>> + 'a {
        let end = crate::schema::domain_end(&self.points);
        ranges
            .into_iter()
            .filter(move |r| 0. <= r.start && r.start < r.end && r.end <= end)
            .map(|span| {
                self.path(span)
                    .into_iter()
                    .map(|p| [p.x, p.y, p.r])
                    .collect()
            })
    }
}

impl Part {
    fn new(stroke: &Stroke, span: InkRange) -> Self {
        let path = stroke.path(span);
        let mut bounds = [
            f64::INFINITY,
            f64::INFINITY,
            f64::NEG_INFINITY,
            f64::NEG_INFINITY,
        ];
        for p in &path {
            bounds[0] = bounds[0].min(p.x - p.r);
            bounds[1] = bounds[1].min(p.y - p.r);
            bounds[2] = bounds[2].max(p.x + p.r);
            bounds[3] = bounds[3].max(p.y + p.r);
        }
        Self {
            id: stroke.object_id,
            span,
            path,
            bounds,
            raw: vec![],
        }
    }

    fn hit(&mut self, sweep: &Sweep, mode: Eraser) {
        if !sweep.overlaps(self.bounds) || self.raw == [self.span] {
            return;
        }
        if self.path.len() == 1 {
            let p = self.path[0];
            if sweep.gap(p, mode) <= 0. {
                self.raw.push(self.span);
            }
            return;
        }
        for pair in self.path.windows(2) {
            if let Some(cut) = sweep.cut(pair[0], pair[1], mode) {
                if !mode.partial {
                    self.raw = vec![self.span];
                    return;
                }
                self.raw.push(cut);
            }
        }
    }

    // Walk away from a hit to the first point whose round cap clears it.
    // Both distance and tip radius are linear along each individual edge.
    fn cap(&self, t: f64, backwards: bool) -> f64 {
        let next = self.path.partition_point(|p| p.t < t);
        if next == 0 || self.path.len() == 1 {
            return self.span.start;
        }
        let mut p = self.path[next - 1].at(self.path[next], t);
        let mut walked = 0.;
        let mut i = if backwards { next - 1 } else { next };
        while let Some(&q) = self.path.get(i) {
            let remaining = p.r - walked;
            walked += (q.x - p.x).hypot(q.y - p.y);
            let spare = walked - q.r;
            if spare >= 0. {
                return p.t + (q.t - p.t) * (remaining / (remaining + spare));
            }
            p = q;
            if backwards {
                if i == 0 {
                    break;
                }
                i -= 1;
            } else {
                i += 1;
            }
        }
        if backwards {
            self.span.start
        } else {
            self.span.end
        }
    }

    fn cuts(&self) -> impl Iterator<Item = InkRange> + '_ {
        self.raw.iter().map(|r| InkRange {
            start: if r.start == self.span.start {
                r.start
            } else {
                self.cap(r.start, true)
            },
            end: if r.end == self.span.end {
                r.end
            } else {
                self.cap(r.end, false)
            },
        })
    }
}

struct Sweep {
    x: f64,
    y: f64,
    dx: f64,
    dy: f64,
    len2: f64,
    radius: f64,
}

// Clip the physical sweep to the sheet, preserving exit and re-entry locations.
fn clip(x: f64, y: f64, dx: f64, dy: f64, [l, t, r, b]: [f64; 4]) -> Option<(f64, f64)> {
    if l > r || t > b {
        return None;
    }
    let (mut lo, mut hi) = (0f64, 1f64);
    for (p, d, min, max) in [(x, dx, l, r), (y, dy, t, b)] {
        if d == 0. {
            if p < min || p > max {
                return None;
            }
        } else {
            let (a, b) = ((min - p) / d, (max - p) / d);
            lo = lo.max(a.min(b));
            hi = hi.min(a.max(b));
        }
    }
    (lo <= hi).then_some((lo, hi))
}

impl Sweep {
    fn new(a: InkPoint, b: InkPoint, radius: f64, window: [f64; 4]) -> Option<Self> {
        let (x, y) = (f64::from(a.u), f64::from(a.v));
        let (dx, dy) = (f64::from(b.u) - x, f64::from(b.v) - y);
        let (lo, hi) = clip(x, y, dx, dy, window)?;
        let (x, y) = (x + lo * dx, y + lo * dy);
        let (dx, dy) = (dx * (hi - lo), dy * (hi - lo));
        Some(Self {
            x,
            y,
            dx,
            dy,
            len2: dx * dx + dy * dy,
            radius,
        })
    }

    fn overlaps(&self, [l, t, r, b]: [f64; 4]) -> bool {
        l <= self.x + self.dx.max(0.) + self.radius
            && r >= self.x + self.dx.min(0.) - self.radius
            && t <= self.y + self.dy.max(0.) + self.radius
            && b >= self.y + self.dy.min(0.) - self.radius
    }

    fn gap(&self, p: Vertex, mode: Eraser) -> f64 {
        let (x, y) = (p.x - self.x, p.y - self.y);
        let u = if self.len2 == 0. {
            0.
        } else {
            ((x * self.dx + y * self.dy) / self.len2).clamp(0., 1.)
        };
        (x - u * self.dx).hypot(y - u * self.dy)
            - self.radius
            - if !mode.partial { p.r } else { 0. }
    }

    fn cut(&self, a: Vertex, b: Vertex, mode: Eraser) -> Option<InkRange> {
        let pad = if !mode.partial { a.r.max(b.r) } else { 0. };
        if !self.overlaps([
            a.x.min(b.x) - pad,
            a.y.min(b.y) - pad,
            a.x.max(b.x) + pad,
            a.y.max(b.y) + pad,
        ]) {
            return None;
        }
        let gap = |t| self.gap(a.at(b, t), mode);
        let first = gap(a.t) <= 0.;
        let last = gap(b.t) <= 0.;
        // Distance to a segment minus linear radius is convex. A sparse
        // segment can intersect even when both of its endpoints miss.
        let inside = if first {
            a.t
        } else if last {
            b.t
        } else {
            let (mut lo, mut hi) = (a.t, b.t);
            for _ in 0..48 {
                let step = (hi - lo) / 3.;
                if gap(lo + step) <= gap(hi - step) {
                    hi -= step;
                } else {
                    lo += step;
                }
            }
            let mid = (lo + hi) / 2.;
            if gap(mid) > 0. {
                return None;
            }
            mid
        };
        let boundary = |mut miss| {
            let mut hit = inside;
            for _ in 0..32 {
                let mid = (hit + miss) / 2.;
                if gap(mid) <= 0. {
                    hit = mid;
                } else {
                    miss = mid;
                }
            }
            hit
        };
        let start = if first || !mode.partial {
            a.t
        } else {
            boundary(a.t)
        };
        let end = if last || !mode.partial {
            b.t
        } else {
            boundary(b.t)
        };
        (start < end).then_some(InkRange { start, end })
    }
}

pub(crate) struct Gesture {
    pub page: Uuid,
    pub mode: Eraser,
    pub radius: f64,
    height: f64,
    last: Option<InkPoint>,
    original: BTreeMap<Uuid, Vec<InkRange>>,
    parts: Vec<Part>,
    pub hits: BTreeMap<Uuid, Vec<InkRange>>,
}

impl PageKind {
    /// Intrinsic height in page widths after the source PDF rotation.
    pub fn height(&self) -> f64 {
        match self {
            PageKind::Canvas(c) => c.height(),
            PageKind::Pdf(s) => {
                let [x0, y0, x1, y1] = s.view_box();
                let ratio = (y1 - y0) / (x1 - x0);
                if (s.rotation as u16).is_multiple_of(180) {
                    ratio
                } else {
                    1. / ratio
                }
            }
        }
    }
}

impl Gesture {
    pub fn new(page: &Page, mode: Eraser, radius: f64) -> Self {
        let height = page.kind.height();
        let mut parts = Vec::new();
        let mut original = BTreeMap::new();
        for stroke in &page.strokes {
            let spans = stroke.visible_ranges();
            if spans.is_empty() {
                continue;
            }
            for &span in &spans {
                parts.push(Part::new(stroke, span));
            }
            original.insert(stroke.object_id, spans);
        }
        Self {
            page: page.unit_id,
            mode,
            radius,
            height,
            last: None,
            original,
            parts,
            hits: BTreeMap::new(),
        }
    }

    pub fn extend(&mut self, batch: &Points, window: Option<[f64; 4]>) -> Vec<InkUpdate> {
        let sheet = [0., 0., 1., self.height];
        let [l, t, r, b] = window.unwrap_or(sheet);
        let window = [l.max(0.), t.max(0.), r.min(1.), b.min(self.height)];
        let mut touched = BTreeSet::new();
        for p in batch.iter() {
            if self.last.is_some_and(|a| a.u == p.u && a.v == p.v) {
                continue;
            }
            let a = self.last.replace(p).unwrap_or(p);
            let Some(sweep) = Sweep::new(a, p, self.radius, window) else {
                continue;
            };
            for part in &mut self.parts {
                let n = part.raw.len();
                part.hit(&sweep, self.mode);
                if part.raw.len() != n {
                    touched.insert(part.id);
                }
            }
        }
        let mut cuts = BTreeMap::<_, Vec<_>>::new();
        for part in &mut self.parts {
            if touched.contains(&part.id) {
                part.raw = InkRange::union(std::mem::take(&mut part.raw));
                cuts.entry(part.id).or_default().extend(part.cuts());
            }
        }
        let mut changes = Vec::new();
        for (id, cuts) in cuts {
            let cuts = InkRange::union(cuts);
            if self.hits.get(&id) == Some(&cuts) {
                continue;
            }
            changes.push(InkUpdate {
                unit_id: self.page,
                object_id: id,
                visible: InkRange::subtract(&self.original[&id], &cuts),
            });
            self.hits.insert(id, cuts);
        }
        changes
    }

    pub fn rollback(self) -> Vec<InkUpdate> {
        self.hits
            .keys()
            .map(|&id| InkUpdate {
                unit_id: self.page,
                object_id: id,
                visible: self.original[&id].clone(),
            })
            .collect()
    }
}
