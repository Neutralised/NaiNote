//! Erase against the geometry at pointer down. Batches only extend the raw
//! centreline hits. Round-cap compensation never feeds back into hit testing.
use crate::{InkPoint, InkRange, Page, PageKind, Points, Stroke, Uuid};
use std::collections::{BTreeMap, BTreeSet};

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
