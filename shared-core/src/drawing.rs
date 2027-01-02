//! Format-independent drawing in intrinsic page widths. A sink installs the
//! supplied page transform and clip once, then paints in command order.
use crate::{Page, PageKind, Paper, Pattern, PdfSource, Rotation};
use std::f64::consts::{FRAC_PI_2, TAU};

/// Paper dimensions in intrinsic page widths.
pub const RULE_WIDTH: f64 = 0.001;
pub const DOT_RADIUS: f64 = 0.0015;

/// The first row is centered on the margin. Include the upper half of its ink.
pub fn tile_top(pattern: Pattern, margin: f64) -> f64 {
    let radius = if pattern == Pattern::Dotted {
        DOT_RADIUS
    } else {
        RULE_WIDTH / 2.
    };
    (margin - radius).max(0.)
}

pub type Point = [f64; 2];

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Frame {
    height: f64,
    rotation: Rotation,
    scale: f64,
    flip_y: bool,
}

fn rotate([x, y]: Point, w: f64, h: f64, rotation: Rotation) -> Point {
    match rotation {
        Rotation::Deg0 => [x, y],
        Rotation::Deg90 => [h - y, x],
        Rotation::Deg180 => [w - x, h - y],
        Rotation::Deg270 => [y, w - x],
    }
}

impl Frame {
    pub fn pdf(page: &Page, canvas_width: f64) -> Self {
        let mut frame = Self::new(page, true);
        frame.scale = match &page.kind {
            PageKind::Canvas(_) => canvas_width / frame.size()[0],
            PageKind::Pdf(src) => source_width(src) * src.user_unit(),
        };
        frame
    }
    pub fn svg(page: &Page) -> Self {
        let mut frame = Self::new(page, false);
        frame.scale = 1000. / frame.size()[0];
        frame
    }
    pub fn block_pdf(height: f64, width: f64) -> Self {
        Self {
            height,
            rotation: Rotation::Deg0,
            scale: width,
            flip_y: true,
        }
    }
    pub fn block_svg(height: f64) -> Self {
        Self {
            height,
            rotation: Rotation::Deg0,
            scale: 1000.,
            flip_y: false,
        }
    }
    fn new(page: &Page, flip_y: bool) -> Self {
        Self {
            height: page.kind.height(),
            rotation: page.extra_rotation,
            scale: 1.,
            flip_y,
        }
    }
    pub fn size(self) -> Point {
        let h = self.height * self.scale;
        match self.rotation {
            Rotation::Deg0 | Rotation::Deg180 => [self.scale, h],
            _ => [h, self.scale],
        }
    }
    pub fn map(self, p: Point) -> Point {
        let [x, y] = rotate(p, 1., self.height, self.rotation);
        [
            x * self.scale,
            if self.flip_y {
                self.size()[1] - y * self.scale
            } else {
                y * self.scale
            },
        ]
    }
    pub fn source_point(self, src: &PdfSource, [x, y]: Point) -> Point {
        let [l, b, r, t] = src.view_box();
        let [u, v] = rotate([x - l, t - y], r - l, t - b, src.rotation);
        let w = source_width(src);
        self.map([u / w, v / w])
    }
}
fn source_width(src: &PdfSource) -> f64 {
    let [l, b, r, t] = src.view_box();
    match src.rotation {
        Rotation::Deg0 | Rotation::Deg180 => r - l,
        _ => t - b,
    }
}

#[derive(Debug, PartialEq)]
pub enum Command<'a> {
    Clip {
        width: f64,
        height: f64,
    },
    Original(&'a PdfSource),
    Background(u32),
    /// Tiled horizontal/vertical rules or dot intersections. Use a native tiling
    /// pattern rather than allocating a command per intersection.
    Tile {
        pattern: Pattern,
        color: u32,
        step: Point,
        /// First grid intersection. Use tile_top for the fill rectangle.
        origin: Point,
    },
    Rule {
        from: Point,
        to: Point,
        color: u32,
    },
    BeginInk(u32, bool),
    Move(Point),
    Line(Point),
    Cubic(Point, Point, Point),
    Close,
    /// One non-zero winding fill for the entire object, including erased fragments.
    Fill,
    Restore,
}

pub fn draw<'a>(page: &'a Page, paper: Option<Paper>, mut emit: impl FnMut(Command<'a>)) {
    use Command::*;
    let height = page.kind.height();
    emit(Clip { width: 1., height });
    match &page.kind {
        PageKind::Pdf(src) => emit(Original(src)),
        PageKind::Canvas(_) => {
            background(height, paper, &mut emit);
        }
    }
    for stroke in page.visible_strokes() {
        emit(BeginInk(stroke.pen.color, stroke.pen.multiply));
        for path in stroke.visible_paths() {
            draw_path(&path, &mut emit);
        }
        emit(Fill);
    }
    emit(Restore);
}

pub fn draw_block<'a>(block: &crate::markdown::Block, mut emit: impl FnMut(Command<'a>)) {
    let Some((height, paper)) = block.ink_layout else {
        return;
    };
    use Command::*;
    emit(Clip { width: 1., height });
    background(height, Some(paper), &mut emit);
    for trace in &block.ink {
        emit(BeginInk(trace.color, trace.multiply));
        for path in &trace.paths {
            draw_path(path, &mut emit);
        }
        emit(Fill);
    }
    emit(Restore);
}

fn background<'a>(height: f64, paper: Option<Paper>, emit: &mut impl FnMut(Command<'a>)) {
    use Command::*;
    if let Some(p) = paper {
        emit(Background(p.paper_color));
        let color = p.line_color;
        if p.pattern != Pattern::Blank {
            let pattern = if p.pattern == Pattern::Cornell {
                Pattern::Lined
            } else {
                p.pattern
            };
            emit(Tile {
                pattern,
                color,
                step: [p.spacing; 2],
                origin: [0., p.top_margin],
            });
            if p.pattern == Pattern::Cornell {
                let bottom = height * 0.8;
                if p.top_margin < bottom {
                    emit(Rule {
                        from: [0.25, p.top_margin],
                        to: [0.25, bottom],
                        color,
                    });
                }
                emit(Rule {
                    from: [0., bottom],
                    to: [1., bottom],
                    color,
                });
            }
        }
    }
}

/// Removing an intermediate tip preserves the convex hull only when it is
/// between the endpoints in position AND radius. Never bridge separate erasures.
fn redundant(a: [f64; 3], b: [f64; 3], c: [f64; 3]) -> bool {
    let Some(axis) = (0..3).find(|&i| a[i] != c[i]) else {
        return a == b;
    };
    let (width, offset) = (c[axis] - a[axis], b[axis] - a[axis]);
    offset.abs() <= width.abs()
        && offset * width >= 0.
        && (0..3).all(|i| (b[i] - a[i]) * width == (c[i] - a[i]) * offset)
}

fn draw_path<'a>(path: &[[f64; 3]], emit: &mut impl FnMut(Command<'a>)) {
    let Some((&first, rest)) = path.split_first() else {
        return;
    };
    let mut start = first;
    let Some((&second, rest)) = rest.split_first() else {
        return disk(start, emit);
    };
    let mut end = second;
    for &next in rest {
        if !redundant(start, end, next) {
            sweep(start, end, emit);
            start = end;
        }
        end = next;
    }
    sweep(start, end, emit);
}

pub fn quadratic(start: Point, control: Point, end: Point) -> Command<'static> {
    let elevate = |p: Point| [(p[0] + 2. * control[0]) / 3., (p[1] + 2. * control[1]) / 3.];
    Command::Cubic(elevate(start), elevate(end), end)
}

fn offset([x, y, r]: [f64; 3], angle: f64) -> Point {
    [x + r * angle.cos(), y + r * angle.sin()]
}

fn arc<'a>(tip: [f64; 3], start: f64, sweep: f64, emit: &mut impl FnMut(Command<'a>)) {
    let n = (sweep.abs() / FRAC_PI_2).ceil() as usize;
    if n == 0 {
        return;
    }
    let step = sweep / n as f64;
    let k = tip[2] * 4. / 3. * (step / 4.).tan();
    for i in 0..n {
        let a = start + i as f64 * step;
        let b = a + step;
        let [x, y] = offset(tip, a);
        let [u, v] = offset(tip, b);
        emit(Command::Cubic(
            [x - k * a.sin(), y + k * a.cos()],
            [u + k * b.sin(), v - k * b.cos()],
            [u, v],
        ));
    }
}
fn disk<'a>(tip: [f64; 3], emit: &mut impl FnMut(Command<'a>)) {
    emit(Command::Move(offset(tip, 0.)));
    arc(tip, 0., TAU, emit);
    emit(Command::Close);
}
/// Convex hull of consecutive pressure discs, with the same winding for every edge.
fn sweep<'a>(a: [f64; 3], b: [f64; 3], emit: &mut impl FnMut(Command<'a>)) {
    let (dx, dy, dr) = (b[0] - a[0], b[1] - a[1], a[2] - b[2]);
    let d = dx.hypot(dy);
    if d <= dr.abs() {
        return disk(if dr >= 0. { a } else { b }, emit);
    }
    let angle = dy.atan2(dx);
    let delta = (dr / d).acos();
    emit(Command::Move(offset(a, angle - delta)));
    emit(Command::Line(offset(b, angle - delta)));
    arc(b, angle - delta, 2. * delta, emit);
    emit(Command::Line(offset(a, angle + delta)));
    arc(a, angle + delta, TAU - 2. * delta, emit);
    emit(Command::Close);
}
