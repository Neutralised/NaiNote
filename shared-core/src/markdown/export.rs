//! Insert navigation without rewriting Markdown or splitting multi-line syntax.
use super::{Block, Error, Result};
use pulldown_cmark::{Event, Options, Parser, Tag};
use std::ops::Range;

#[derive(Default)]
pub struct ExportSource {
    text: String,
    anchors: Vec<Anchor>,
}
struct Anchor {
    line: Range<usize>,
    html: String,
    placement: Option<(usize, bool)>,
}

fn separate(out: &mut String, html: &str) {
    if !out.is_empty() && !out.ends_with("\n\n") {
        out.push('\n');
    }
    out.push_str(html);
    out.push_str("\n\n");
}

impl ExportSource {
    pub fn push(&mut self, out: &mut String, block: &Block, anchor: &str) -> Result<()> {
        let cell = if anchor.is_empty() {
            None
        } else {
            block.style["cells"][0][0].as_u64().map(|n| n as usize)
        };
        let (source, offset) = block
            .source_with_offset(cell)
            .ok_or(Error::Invalid("source offsets"))?;
        if block.kind != "textBlock" {
            self.flush(out);
            if !anchor.is_empty() {
                separate(out, anchor);
            }
            out.push_str(&source);
            out.push('\n');
            return Ok(());
        }
        let start = self.text.len();
        self.text.push_str(&source);
        if !anchor.is_empty() {
            self.anchors.push(Anchor {
                line: start..self.text.len(),
                html: anchor.into(),
                placement: offset.map(|at| (start + at, false)),
            });
        }
        self.text.push('\n');
        Ok(())
    }

    pub fn flush(&mut self, out: &mut String) {
        if !self.anchors.is_empty() {
            self.locate();
            self.anchors
                .sort_by_key(|a| a.placement.unwrap_or((a.line.start, true)).0);
            let mut last = 0;
            for anchor in self.anchors.drain(..) {
                let (at, standalone) = anchor.placement.unwrap_or((anchor.line.start, true));
                out.push_str(&self.text[last..at]);
                if standalone {
                    separate(out, &anchor.html);
                } else {
                    out.push_str(&anchor.html);
                }
                last = at;
            }
            out.push_str(&self.text[last..]);
        } else {
            out.push_str(&self.text);
        }
        self.text.clear();
    }

    fn locate(&mut self) {
        let parser = Parser::new_ext(
            &self.text,
            Options::ENABLE_TASKLISTS | Options::ENABLE_TABLES | Options::ENABLE_STRIKETHROUGH,
        );
        let line_start = |at: usize| self.text[..at].rfind('\n').map_or(0, |i| i + 1);
        let anchors = &mut self.anchors;
        // Definitions have no inline events. Keep their address and title together.
        for (_, def) in parser.reference_definitions().iter() {
            let start = anchors.partition_point(|a| a.line.end < def.span.start);
            let at = line_start(def.span.start);
            for a in anchors[start..]
                .iter_mut()
                .take_while(|a| a.line.start < def.span.end)
            {
                a.placement = Some((at, true));
            }
        }
        let mut pending = anchors.iter_mut().peekable();
        for (event, span) in parser.into_offset_iter() {
            let standalone = match event {
                Event::Start(Tag::CodeBlock(_) | Tag::HtmlBlock) => true,
                Event::Start(
                    Tag::Emphasis
                    | Tag::Strong
                    | Tag::Strikethrough
                    | Tag::Link { .. }
                    | Tag::Image { .. },
                )
                | Event::Text(_)
                | Event::Code(_)
                | Event::InlineHtml(_) => false,
                _ => continue,
            };
            // The outermost inline event covers continuation lines too. Skip
            // list markers, quote prefixes and checkboxes before the first token.
            let Some(next) = pending.peek() else { break };
            if next.line.start >= span.end {
                continue;
            }
            let mut at = span.start;
            if standalone {
                at = line_start(at);
            } else if self.text.as_bytes()[..at]
                .iter()
                .rev()
                .take_while(|&&b| b == b'\\')
                .count()
                % 2
                == 1
            {
                at -= 1;
            }
            while pending.peek().is_some_and(|a| a.line.start < span.end) {
                let a = pending.next().unwrap();
                if a.line.end <= span.start || (!standalone && a.placement.is_some()) {
                    continue;
                }
                a.placement = Some((at, standalone));
            }
        }
    }
}
