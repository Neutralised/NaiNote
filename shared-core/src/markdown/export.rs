//! Restore portable source from a disposable projected block. Only generated
//! anchors bypass literal HTML escaping.
use super::{Block, Error, Result};
use pulldown_cmark::{Event, Parser};
use std::collections::HashSet;

impl Block {
    pub fn write_export_source(
        mut self,
        out: &mut String,
        targets: &HashSet<String>,
        anchor: &str,
    ) -> Result<()> {
        let text = self.kind == "textBlock";
        if text {
            self.prepare_table_source();
            let mut opening = None;
            for i in 0..self.delimiters.len() {
                let token = &self.delimiters[i].1;
                if token == "[" {
                    opening = Some(i);
                }
                if let Some(target) = token
                    .strip_prefix("](")
                    .and_then(|t| t.strip_suffix(')'))
                    .filter(|t| t.starts_with('#'))
                {
                    if targets.contains(target) {
                        self.delimiters[i].1 = format!("]({})", target.replace(':', "-"));
                    } else if let Some(start) = opening.take() {
                        self.delimiters[start].1.clear();
                        self.delimiters[i].1.clear();
                    }
                }
            }
        }
        // Reference labels are presentation marks in UTF-16 coordinates. Omit
        // only their brackets and reference suffix when the target is gone.
        let marks = self.style["marks"]
            .as_array()
            .map(Vec::as_slice)
            .unwrap_or_default();
        let mut hidden = marks
            .windows(3)
            .filter(|m| {
                m[0][2] == "hidden"
                    && m[1][2] == "link"
                    && m[2][2] == "hidden"
                    && m[1][3]
                        .as_str()
                        .is_some_and(|s| s.starts_with('#') && !targets.contains(s))
            })
            .flat_map(|m| [&m[0], &m[2]])
            .filter_map(|m| Some(m[0].as_u64()? as usize..m[1].as_u64()? as usize))
            .peekable();
        let mut math = self
            .spans
            .iter()
            .filter(|s| s.attrs["math"] == true)
            .peekable();
        let mut masked =
            (text && self.text.contains('<') && math.peek().is_some()).then(String::new);
        let source = self
            .render_source(|pos, ch, src| {
                while hidden.peek().is_some_and(|r| r.end <= pos) {
                    hidden.next();
                }
                if hidden.peek().is_some_and(|r| r.contains(&pos)) {
                    return;
                }
                if let Some(mask) = &mut masked {
                    while math.peek().is_some_and(|s| s.end <= pos) {
                        math.next();
                    }
                    mask.push_str(&src[mask.len()..]);
                    mask.push(
                        if ch.is_ascii_punctuation() && math.peek().is_some_and(|s| s.start <= pos)
                        {
                            'x'
                        } else {
                            ch
                        },
                    );
                }
                src.push(ch);
            })
            .ok_or(Error::Invalid("source offsets"))?;
        if let Some(mask) = &mut masked {
            mask.push_str(&source[mask.len()..]);
        }
        let mut separate = !text || self.style["type"] == "rule";
        let mut source = source;
        if text && (source.contains('<') || source.contains("]:")) {
            let (escaped, definition) =
                literal_markup(&source, masked.as_deref().unwrap_or(&source), targets);
            source = escaped;
            separate |= definition;
        }
        if !anchor.is_empty() {
            if separate {
                if !out.is_empty() && !out.ends_with("\n\n") {
                    out.push('\n');
                }
                out.push_str(anchor);
                out.push_str("\n\n");
            } else {
                // Only structural prefixes (table border, list/quote or
                // heading marker) precede an inline anchor.
                let at = if let Some(cell) = self.style["cells"][0][0].as_u64() {
                    super::source::byte_offset(&self.text, cell as usize)?
                } else if self.style["type"] == "listItem"
                    || self.style["quoteDepth"].as_u64().unwrap_or_default() > 0
                    || (self.style["type"] == "heading"
                        && self
                            .delimiters
                            .first()
                            .is_some_and(|(at, token)| *at == 0 && token.starts_with('#')))
                {
                    self.delimiters
                        .first()
                        .map_or(0, |(_, prefix)| prefix.len())
                } else {
                    0
                };
                if !source.is_char_boundary(at) {
                    return Err(Error::Invalid("anchor offset"));
                }
                source.insert_str(at, anchor);
            }
        }
        out.push_str(&source);
        out.push('\n');
        Ok(())
    }
}

fn literal_markup(source: &str, masked: &str, targets: &HashSet<String>) -> (String, bool) {
    let content = masked.trim_start_matches([' ', '\t']);
    let indent = masked.len() - content.len();
    let parser = Parser::new(content);
    if let Some((_, def)) = parser.reference_definitions().iter().next() {
        if (def.dest.starts_with("#unit:") || def.dest.starts_with("#block:"))
            && let Some((label, tail)) = source.split_once("]:")
        {
            if !targets.contains(def.dest.as_ref()) {
                return (String::new(), true);
            }
            return (
                format!(
                    "{label}]:{}",
                    tail.replacen(def.dest.as_ref(), &def.dest.replace(':', "-"), 1)
                ),
                true,
            );
        }
        return (source.to_owned(), true);
    }
    let mut out = String::new();
    let mut last = 0;
    for (ev, r) in parser.into_offset_iter() {
        if !matches!(ev, Event::Html(_) | Event::InlineHtml(_)) {
            continue;
        }
        let range = r.start + indent..r.end + indent;
        let raw = &source[range.clone()];
        if matches!(
            raw.to_ascii_lowercase().as_str(),
            "<br>" | "<br/>" | "<br />" | "<u>" | "</u>"
        ) {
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
    (out, false)
}
