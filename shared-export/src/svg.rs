//! The only SVG inputs are numeric drawing commands and locally encoded pixels.
use base64::{display::Base64Display, engine::general_purpose::STANDARD};
use shared_core::drawing::{self, Command, DOT_RADIUS, Frame, RULE_WIDTH};
use shared_core::{Page, Paper, Pattern, markdown::Block};
use std::io::{self, BufWriter, Write};

pub(super) fn page(
    out: &mut impl Write,
    page: &Page,
    paper: Option<Paper>,
    png: Option<&[u8]>,
) -> io::Result<()> {
    let out = &mut BufWriter::new(out);
    let frame = Frame::svg(page);
    start(out, frame, png)?;
    let mut result = Ok(());
    drawing::draw(page, paper, |cmd| {
        if result.is_ok() {
            result = paint(out, cmd, page.kind.height())
        }
    });
    result?;
    out.flush()
}
pub(super) fn block(out: &mut impl Write, b: &Block, height: f64) -> io::Result<()> {
    let out = &mut BufWriter::new(out);
    start(out, Frame::block_svg(height), None)?;
    let mut result = Ok(());
    drawing::draw_block(b, |cmd| {
        if result.is_ok() {
            result = paint(out, cmd, height)
        }
    });
    result?;
    out.flush()
}
fn start(out: &mut impl Write, frame: Frame, png: Option<&[u8]>) -> io::Result<()> {
    let [w, h] = frame.size();
    let [x, y] = frame.map([0., 0.]);
    let [a, b] = frame.map([1., 0.]);
    let [c, d] = frame.map([0., 1.]);
    let [a, b, c, d] = [a - x, b - y, c - x, d - y];
    write!(
        out,
        r#"<svg xmlns="http://www.w3.org/2000/svg" xmlns:xlink="http://www.w3.org/1999/xlink" width="{w}" height="{h}" viewBox="0 0 {w} {h}" overflow="hidden">"#
    )?;
    if let Some(bytes) = png {
        write!(
            out,
            r#"<image width="{w}" height="{h}" preserveAspectRatio="none" xlink:href="data:image/png;base64,"#
        )?;
        write!(out, r#"{}"/>"#, Base64Display::new(bytes, &STANDARD))?;
    }
    write!(out, r#"<g transform="matrix({a} {b} {c} {d} {x} {y})">"#)
}
fn color(property: &str, argb: u32) -> String {
    format!(
        r##"{property}="#{:06x}" opacity="{}""##,
        argb & 0xffffff,
        (argb >> 24) as f64 / 255.
    )
}
fn paint(out: &mut impl Write, cmd: Command<'_>, height: f64) -> io::Result<()> {
    use Command::*;
    match cmd {
        Clip { .. } | Original(_) => Ok(()), // The outer viewport clips both transformed layers.
        Background(c) => write!(
            out,
            r#"<rect width="1" height="{height}" {}/>"#,
            color("fill", c)
        ),
        Tile {
            pattern,
            step: [s, _],
            origin: [_, y],
            color: c,
        } => {
            if y >= height {
                return Ok(());
            }
            let half = s / 2.;
            let top = drawing::tile_top(pattern, y);
            write!(
                out,
                r#"<defs><pattern id="paper" patternUnits="userSpaceOnUse" x="{}" y="{}" width="{s}" height="{s}">"#,
                -half,
                y - half
            )?;
            if pattern == Pattern::Dotted {
                write!(
                    out,
                    r#"<circle cx="{half}" cy="{half}" r="{DOT_RADIUS}" {}/>"#,
                    color("fill", c)
                )?;
            } else {
                write!(
                    out,
                    r#"<path {} stroke-width="{RULE_WIDTH}" d="M0 {half}H{s}"#,
                    color("stroke", c)
                )?;
                if pattern == Pattern::Grid {
                    write!(out, "M{half} 0V{s}")?;
                }
                write!(out, "\"/>")?;
            }
            write!(
                out,
                r#"</pattern></defs><rect y="{top}" width="1" height="{}" fill="url(#paper)"/>"#,
                height - top
            )
        }
        Rule {
            from: [x, y],
            to: [a, b],
            color: c,
        } => write!(
            out,
            r#"<path {} stroke-width="{RULE_WIDTH}" d="M{x} {y}L{a} {b}"/>"#,
            color("stroke", c)
        ),
        BeginInk(c, multiply) => {
            write!(out, r#"<path {}"#, color("fill", c))?;
            if multiply {
                out.write_all(br#" style="mix-blend-mode: multiply""#)?;
            }
            out.write_all(br#" d=""#)
        }
        Move([x, y]) => write!(out, "M{x} {y}"),
        Line([x, y]) => write!(out, "L{x} {y}"),
        Cubic([a, b], [c, d], [x, y]) => write!(out, "C{a} {b} {c} {d} {x} {y}"),
        Close => out.write_all(b"Z"),
        Fill => out.write_all(b"\"/>"),
        Restore => out.write_all(b"</g></svg>"),
    }
}
