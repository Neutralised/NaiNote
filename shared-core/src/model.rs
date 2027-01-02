use std::collections::{BTreeMap, BTreeSet};

use loro::LoroBinaryValue;

use crate::{Error, Result, Uuid};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
#[repr(u16)]
pub enum Rotation {
    #[default]
    Deg0 = 0,
    Deg90 = 90,
    Deg180 = 180,
    Deg270 = 270,
}

impl TryFrom<i64> for Rotation {
    type Error = Error;

    fn try_from(degrees: i64) -> Result<Self> {
        match degrees {
            0 => Ok(Self::Deg0),
            90 => Ok(Self::Deg90),
            180 => Ok(Self::Deg180),
            270 => Ok(Self::Deg270),
            _ => Err(Error::Invalid("rotation")),
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct PdfSource {
    hash: String,
    pub page_index: u32,
    view_box: [f64; 4],
    user_unit: f64,
    pub rotation: Rotation,
}

impl PdfSource {
    /// The zero-based source page uses the effective PDF crop box before rotation.
    pub fn new(
        hash: impl Into<String>,
        page_index: u32,
        view_box: [f64; 4],
        user_unit: f64,
        rotation: Rotation,
    ) -> Result<Self> {
        let hash = hash.into();
        if hash.len() != 64
            || !hash
                .bytes()
                .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
        {
            return Err(Error::Invalid("PDF hash"));
        }
        let [x0, y0, x1, y1] = view_box;
        let (width, height) = (x1 - x0, y1 - y0);
        // Match the aspect ratios supported by Android's PdfSource.
        if !width.is_finite()
            || !height.is_finite()
            || width <= 0.0
            || height <= 0.0
            || !(0.1..=10.0).contains(&(width / height))
        {
            return Err(Error::Invalid("PDF view box"));
        }
        if !user_unit.is_finite() || user_unit <= 0.0 {
            return Err(Error::Invalid("PDF user unit"));
        }
        Ok(Self {
            hash,
            page_index,
            view_box,
            user_unit,
            rotation,
        })
    }

    pub fn hash(&self) -> &str {
        &self.hash
    }

    pub fn view_box(&self) -> [f64; 4] {
        self.view_box
    }

    pub fn user_unit(&self) -> f64 {
        self.user_unit
    }
}

/// Blank paper, with height measured in page widths.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Canvas {
    height: f64,
}

impl Canvas {
    pub const A4: Self = Self {
        height: 297.0 / 210.0,
    };

    pub fn new(height: f64) -> Result<Self> {
        if !height.is_finite() || height <= 0.0 {
            return Err(Error::Invalid("canvas height"));
        }
        Ok(Self { height })
    }

    pub fn height(self) -> f64 {
        self.height
    }
}

#[derive(Clone, Debug, PartialEq)]
pub enum PageKind {
    Pdf(PdfSource),
    Canvas(Canvas),
}

impl Default for PageKind {
    fn default() -> Self {
        Self::Canvas(Canvas::A4)
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct InkPoint {
    pub u: f32,
    pub v: f32,
    pub pressure: f32,
}

/// Validated, nonempty pointsBin. Coordinates can extend beyond the page.
#[derive(Clone, Debug, PartialEq)]
pub struct Points(pub(crate) LoroBinaryValue);

impl Points {
    const STRIDE: usize = 12;

    pub fn new(samples: &[InkPoint]) -> Result<Self> {
        let mut bytes = Vec::with_capacity(samples.len() * Self::STRIDE);
        for sample in samples {
            bytes.extend(sample.u.to_le_bytes());
            bytes.extend(sample.v.to_le_bytes());
            bytes.extend(sample.pressure.to_le_bytes());
        }
        Self::from_bytes(bytes)
    }

    pub fn from_bytes(bytes: impl Into<Vec<u8>>) -> Result<Self> {
        Self::parse(bytes.into().into())
    }

    pub(crate) fn parse(bytes: LoroBinaryValue) -> Result<Self> {
        if bytes.is_empty() || !bytes.len().is_multiple_of(Self::STRIDE) {
            return Err(Error::Invalid("pointsBin length"));
        }
        let points = Self(bytes);
        for sample in points.iter() {
            if !sample.u.is_finite()
                || !sample.v.is_finite()
                || !(0.0..=1.0).contains(&sample.pressure)
            {
                return Err(Error::Invalid("ink sample"));
            }
        }
        Ok(points)
    }

    pub fn is_dot(&self) -> bool {
        let mut samples = self.iter();
        let first = samples.next().unwrap(); // Points is nonempty.
        samples.all(|p| p.u == first.u && p.v == first.v)
    }

    pub fn as_bytes(&self) -> &[u8] {
        &self.0
    }

    pub fn iter(&self) -> impl ExactSizeIterator<Item = InkPoint> + '_ {
        self.0
            .as_chunks::<{ Self::STRIDE }>()
            .0
            .iter()
            .map(|bytes| InkPoint {
                u: f32::from_le_bytes(bytes[0..4].try_into().unwrap()),
                v: f32::from_le_bytes(bytes[4..8].try_into().unwrap()),
                pressure: f32::from_le_bytes(bytes[8..12].try_into().unwrap()),
            })
    }

    /// Slice a contiguous parameter span in local sample coordinates, interpolating endpoints.
    pub(crate) fn slice(&self, span: InkRange) -> Result<Self> {
        let end = crate::schema::domain_end(self);
        if !(0.0 <= span.start && span.start < span.end && span.end <= end) {
            return Err(Error::Invalid("split range"));
        }
        if self.is_dot() {
            return Ok(self.clone());
        }
        let first = span.start.floor() as usize;
        let last = span.end.ceil() as usize;
        let mut samples: Vec<InkPoint> = self.iter().skip(first).take(last - first + 1).collect();
        if samples.len() > 1 {
            let n = samples.len() - 1;
            let lerp = |a: InkPoint, b: InkPoint, f: f64| {
                let mix =
                    |x: f32, y: f32| (f64::from(x) + (f64::from(y) - f64::from(x)) * f) as f32;
                InkPoint {
                    u: mix(a.u, b.u),
                    v: mix(a.v, b.v),
                    pressure: mix(a.pressure, b.pressure).clamp(0.0, 1.0),
                }
            };
            // Compute both endpoints before mutating; the span may lie inside one segment.
            let start_pt = lerp(samples[0], samples[1], span.start - first as f64);
            let end_pt = lerp(samples[n - 1], samples[n], span.end - (last - 1) as f64);
            samples[0] = start_pt;
            samples[n] = end_pt;
        }
        Self::new(&samples)
    }
}

/// Solid, round freehand pen with linear pressure response. Color is ARGB.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Pen {
    pub multiply: bool,
    pub color: u32,
    width: f32,
    thinning: f32,
}

impl Default for Pen {
    fn default() -> Self {
        Self {
            color: 0xff3553cd,
            multiply: false,
            width: 0.0045,
            thinning: 5.0 / 9.0,
        }
    }
}

impl Pen {
    pub fn new(color: u32, width: f32, thinning: f32) -> Result<Self> {
        if !width.is_finite() || width <= 0.0 || !(-1.0..=1.0).contains(&thinning) {
            return Err(Error::Invalid("pen"));
        }
        Ok(Self {
            color,
            width,
            thinning,
            multiply: false,
        })
    }

    pub fn width(self) -> f32 {
        self.width
    }

    pub(crate) fn scale_width(&mut self, scale: f64) {
        self.width = (f64::from(self.width) * scale).clamp(0.00001, 1.) as f32;
    }

    pub fn thinning(self) -> f32 {
        self.thinning
    }
}

/// An owned projection. Hidden pages and erased strokes retain their original order.
#[derive(Clone, Debug, PartialEq)]
pub struct NoteView {
    pub doc_id: Uuid,
    pub default_canvas: Canvas,
    pub pages: Vec<Page>,
}

impl NoteView {
    pub fn visible_pages(&self) -> impl Iterator<Item = &Page> {
        self.pages
            .iter()
            .filter(|page| !page.creation_undone && page.hidden_by.is_empty())
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct Page {
    pub unit_id: Uuid,
    pub kind: PageKind,
    pub extra_rotation: Rotation,
    /// The reserved init mask is independent of explicit deletion IDs.
    pub creation_undone: bool,
    pub hidden_by: BTreeSet<Uuid>,
    pub strokes: Vec<Stroke>,
}

impl Page {
    pub fn visible_strokes(&self) -> impl Iterator<Item = &Stroke> {
        self.strokes.iter().filter(|stroke| stroke.is_visible())
    }
}

/// Coefficients of a similarity transform in page coordinates.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Projection {
    pub cos: f64,
    pub sin: f64,
    pub tx: f64,
    pub ty: f64,
}

impl Projection {
    pub fn apply(self, point: InkPoint) -> [f64; 2] {
        let (x, y) = (f64::from(point.u), f64::from(point.v));
        [
            self.cos * x - self.sin * y + self.tx,
            self.sin * x + self.cos * y + self.ty,
        ]
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct Stroke {
    pub(crate) projection: Option<Projection>,
    pub object_id: Uuid,
    pub points: Points,
    pub pen: Pen,
    pub creation_undone: bool,
    /// Gestures covering the entire stroke.
    pub erased_by: BTreeSet<Uuid>,
    /// Remaining gestures, in original sample coordinates, grouped by gesture ID.
    pub partial_erases: BTreeMap<Uuid, Vec<InkRange>>,
    /// Split-off target object IDs covering the entire stroke.
    pub split_by: BTreeSet<Uuid>,
    /// Partial split-off ranges, in original sample coordinates, keyed by target object ID.
    pub partial_splits: BTreeMap<Uuid, Vec<InkRange>>,
}

/// Interval on the original stroke, before any erasures.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct InkRange {
    pub start: f64,
    pub end: f64,
}

impl InkRange {
    /// Both inputs are sorted, disjoint intervals in original sample coordinates.
    pub(crate) fn subtract(visible: &[Self], cuts: &[Self]) -> Vec<Self> {
        let mut result = Vec::new();
        let mut cuts = cuts.iter().peekable();
        for &Self { mut start, end } in visible {
            while let Some(cut) = cuts.peek() {
                if cut.start >= end {
                    break;
                }
                if start < cut.start {
                    result.push(Self {
                        start,
                        end: cut.start,
                    });
                }
                start = start.max(cut.end);
                if cut.end > end {
                    break;
                }
                cuts.next();
            }
            if start < end {
                result.push(Self { start, end });
            }
        }
        result
    }

    pub(crate) fn intersect(a: &[Self], b: &[Self]) -> Vec<Self> {
        let mut result = Vec::new();
        let (mut i, mut j) = (0, 0);
        while i < a.len() && j < b.len() {
            let start = a[i].start.max(b[j].start);
            let end = a[i].end.min(b[j].end);
            if start < end {
                result.push(Self { start, end });
            }
            if a[i].end < b[j].end {
                i += 1;
            } else {
                j += 1;
            }
        }
        result
    }

    pub(crate) fn union(mut ranges: Vec<Self>) -> Vec<Self> {
        ranges.sort_unstable_by(|a, b| a.start.total_cmp(&b.start));
        let mut merged: Vec<Self> = Vec::new();
        for range in ranges {
            if let Some(last) = merged.last_mut()
                && last.end >= range.start
            {
                last.end = last.end.max(range.end);
            } else {
                merged.push(range);
            }
        }
        merged
    }
}

impl Stroke {
    pub fn fresh(object_id: Uuid, points: Points, pen: Pen) -> Self {
        Self {
            object_id,
            points,
            pen,
            projection: None,
            creation_undone: false,
            erased_by: BTreeSet::new(),
            partial_erases: BTreeMap::new(),
            split_by: BTreeSet::new(),
            partial_splits: BTreeMap::new(),
        }
    }

    pub(crate) fn page_point(&self, point: InkPoint) -> [f64; 2] {
        match self.projection {
            Some(projection) => projection.apply(point),
            None => [point.u.into(), point.v.into()],
        }
    }

    /// Android consumes packed f32 points. Keep the full precision for core hit tests.
    pub fn page_points_bin(&self) -> Vec<u8> {
        let Some(projection) = self.projection else {
            return self.points.as_bytes().to_vec();
        };
        let mut bytes = Vec::with_capacity(self.points.as_bytes().len());
        for p in self.points.iter() {
            let [x, y] = projection.apply(p);
            bytes.extend((x as f32).to_le_bytes());
            bytes.extend((y as f32).to_le_bytes());
            bytes.extend(p.pressure.to_le_bytes());
        }
        bytes
    }

    pub fn visible_ranges(&self) -> Vec<InkRange> {
        if self.creation_undone || !self.erased_by.is_empty() || !self.split_by.is_empty() {
            return Vec::new();
        }
        visible_ranges_combined(
            &self.partial_erases,
            &self.partial_splits,
            crate::schema::domain_end(&self.points),
        )
    }

    pub fn is_visible(&self) -> bool {
        !self.creation_undone
            && self.erased_by.is_empty()
            && self.split_by.is_empty()
            && (self.partial_erases.len() + self.partial_splits.len() < 2
                || !self.visible_ranges().is_empty())
    }
}

pub(crate) fn visible_ranges_combined(
    erases: &BTreeMap<Uuid, Vec<InkRange>>,
    splits: &BTreeMap<Uuid, Vec<InkRange>>,
    end: f64,
) -> Vec<InkRange> {
    let cuts = InkRange::union(
        erases
            .values()
            .chain(splits.values())
            .flatten()
            .copied()
            .collect(),
    );
    InkRange::subtract(&[InkRange { start: 0., end }], &cuts)
}
