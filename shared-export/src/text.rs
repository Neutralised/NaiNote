use pulldown_cmark::{Event, Parser};
use shared_core::{Uuid, markdown::Block};
use std::collections::HashSet;
// Keep generated anchors out of unreferenced paragraphs and list/table boundaries.
pub(super) struct Links(pub HashSet<String>);
impl Links {
    pub fn anchor(&self, kind: &str, id: Uuid) -> String {
        if self.0.contains(&format!("#{kind}:{id}")) {
            format!(r#"<a id="{kind}-{id}"></a>"#)
        } else {
            String::new()
        }
    }
}
fn escape(out: &mut String, s: &str) {
    for c in s.chars() {
        match c {
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '&' => out.push_str("&amp;"),
            _ => {
                if "\\`*_{}[]#!~$=^|".contains(c) {
                    out.push('\\');
                }
                out.push(c);
            }
        }
    }
}
pub(super) fn image(alt: &str, path: &str) -> String {
    let mut out = String::from("![");
    escape(&mut out, &alt.replace(['\n', '\r'], " "));
    format!("{out}]({path})")
}
impl Links {
    pub fn write(
        &self,
        out: &mut String,
        mut b: Block,
        anchor: String,
        asset: Option<&str>,
    ) -> super::Result<()> {
        if let Some(path) = asset {
            out.push_str(&anchor);
            let alt = if b.kind == "inkBlock" {
                "手写推导"
            } else {
                &b.text
            };
            out.push_str(&image(alt, path));
        } else {
            if b.kind == "textBlock" {
                b.prepare_table_source();
                // Work on the projected source delimiters only. Literal examples,
                // code and formula bodies can contain identical looking targets.
                let mut opening = None;
                for i in 0..b.delimiters.len() {
                    let token = &b.delimiters[i].1;
                    if token == "[" {
                        opening = Some(i);
                    }
                    if let Some(target) = token
                        .strip_prefix("](")
                        .and_then(|t| t.strip_suffix(')'))
                        .filter(|t| t.starts_with('#'))
                    {
                        if self.0.contains(target) {
                            b.delimiters[i].1 = format!("]({})", target.replace(':', "-"));
                        } else if let Some(start) = opening.take() {
                            b.delimiters[start].1.clear();
                            b.delimiters[i].1.clear();
                        }
                    }
                }
                if !anchor.is_empty() {
                    if let Some(at) = b.style["cells"][0][0].as_u64() {
                        // cells and delimiters use UTF-16, before source markup.
                        let i = b.delimiters.partition_point(|(pos, _)| *pos < at as usize);
                        b.delimiters.insert(i, (at as usize, anchor));
                    } else if b.style["type"] == "rule" {
                        out.push_str(&anchor);
                        out.push_str("\n\n");
                    } else {
                        let prefix = b.style["type"] == "listItem"
                            || b.style["quoteDepth"].as_u64().unwrap_or_default() > 0
                            || (b.style["type"] == "heading"
                                && b.delimiters
                                    .first()
                                    .is_some_and(|(_, t)| t.starts_with('#')));
                        b.delimiters
                            .insert(usize::from(prefix).min(b.delimiters.len()), (0, anchor));
                    }
                }
            } else if !anchor.is_empty() {
                out.push_str(&anchor);
                out.push_str("\n\n");
            }
            let source = b
                .markdown_source()
                .ok_or_else(|| super::error("invalid source offsets"))?;
            if b.kind == "textBlock" && (b.text.contains('<') || b.text.contains("]:")) {
                let masked = mask_math(&mut b);
                self.literal_markup(out, &source, masked.as_deref().unwrap_or(&source));
            } else {
                out.push_str(&source);
            }
        }
        out.push('\n');
        Ok(())
    }

    // Keep author text that would become raw HTML inert. Markdown autolinks,
    // code spans and the supported underline/break syntax keep their source.
    fn literal_markup(&self, out: &mut String, source: &str, masked: &str) {
        let parser = Parser::new(masked);
        if let Some((_, def)) = parser.reference_definitions().iter().next()
            && (def.dest.starts_with("#unit:") || def.dest.starts_with("#block:"))
            && let Some((label, tail)) = source.split_once("]:")
        {
            out.push_str(label);
            out.push_str("]:");
            out.push_str(&tail.replacen(def.dest.as_ref(), &def.dest.replace(':', "-"), 1));
            return;
        }
        let mut last = 0;
        for (ev, range) in parser.into_offset_iter() {
            if !matches!(ev, Event::Html(_) | Event::InlineHtml(_)) {
                continue;
            }
            let raw = &source[range.clone()];
            if matches!(
                raw.to_ascii_lowercase().as_str(),
                "<br>" | "<br/>" | "<br />" | "<u>" | "</u>" | "</a>"
            ) || raw
                .strip_prefix("<a id=\"block-")
                .and_then(|s| s.strip_suffix("\">"))
                .is_some_and(|id| Uuid::parse_str(id).is_ok())
            {
                continue;
            }
            out.push_str(&source[last..range.start]);
            out.push_str(
                &raw.replace('&', "&amp;")
                    .replace('<', "&lt;")
                    .replace('>', "&gt;"),
            );
            last = range.end;
        }
        out.push_str(&source[last..]);
    }
}

// Parse HTML against a copy with formula punctuation hidden. Replacing only
// ASCII keeps both UTF-16 delimiter offsets and parser byte ranges unchanged.
fn mask_math(block: &mut Block) -> Option<String> {
    let mut math = block
        .spans
        .iter()
        .filter(|s| s.attrs["math"] == true)
        .peekable();
    math.peek()?;
    let mut pos = 0;
    block.text = block
        .text
        .chars()
        .map(|c| {
            while math.peek().is_some_and(|s| s.end <= pos) {
                math.next();
            }
            let hide = c.is_ascii_punctuation() && math.peek().is_some_and(|s| s.start <= pos);
            pos += c.len_utf16();
            if hide { 'x' } else { c }
        })
        .collect();
    block.markdown_source()
}
