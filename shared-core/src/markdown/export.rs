//! Insert navigation without rewriting Markdown or splitting multi-line syntax.
use super::{Block, Error, Result};
use pulldown_cmark::{CodeBlockKind, Event, Options, Parser, Tag};
use std::ops::Range;

/// A reference definition can follow any number of independent blocks.
#[derive(Default)]
pub struct ExportSource {
    text: String,
    math: Vec<Range<usize>>,
    anchors: Vec<Anchor>,
    header: Option<usize>,
}
struct Anchor {
    line: Range<usize>,
    html: String,
    placement: Option<Placement>,
    container: Option<Container>,
}
#[derive(Clone, Copy)]
enum Placement {
    Inline(usize),
    Separate(usize),
    Line(usize),
}
#[derive(Clone, Copy)]
enum Container {
    Item(usize),
    Quote(usize),
}
use Placement::{Inline, Line, Separate};

impl Anchor {
    fn at(&self) -> usize {
        match self.placement {
            Some(Inline(at) | Separate(at) | Line(at)) => at,
            None => self.line.start,
        }
    }
    fn write(self, text: &str, out: &mut String) {
        if matches!(self.placement, Some(Inline(_))) {
            out.push_str(&self.html);
            return;
        }
        let prefix = self
            .container
            .map(|c| c.continuation(text))
            .unwrap_or_default();
        let separate = !matches!(self.placement, Some(Line(_)));
        let blank = prefix.trim_end();
        if separate && !out.is_empty() && !out.ends_with("\n\n") {
            out.push_str(blank);
            out.push('\n');
        }
        out.push_str(&prefix);
        out.push_str(&self.html);
        out.push('\n');
        if separate {
            out.push_str(blank);
            out.push('\n');
        }
    }
}

impl ExportSource {
    pub fn push_image(&mut self, image: &str, anchor: &str) {
        if !self.text.is_empty() && !self.text.ends_with("\n\n") {
            self.text.push('\n');
        }
        let start = self.text.len();
        self.text.push_str(image);
        self.record(start, anchor, Some(Inline(start)));
        self.text.push_str("\n\n");
    }
    pub fn push(&mut self, block: &Block, anchor: &str) -> Result<()> {
        let kind = &block.style["type"];
        let cell = if !anchor.is_empty() || kind == "tableHead" {
            block.style["cells"][0][0].as_u64().map(|n| n as usize)
        } else {
            None
        };
        let (source, offset) = block
            .source_with_offset(cell)
            .ok_or(Error::Invalid("source offsets"))?;
        let start = self.text.len();
        self.text.push_str(&source);
        if block.kind == "mathBlock" {
            self.math.push(start..self.text.len());
        }
        let inline = if kind == "tableDelimiter" {
            self.header
        } else {
            offset.map(|n| start + n)
        };
        self.header = inline;
        let placement = if block.kind == "textBlock" {
            inline.map(Inline)
        } else {
            Some(Separate(start))
        };
        self.record(start, anchor, placement);
        self.text.push('\n');
        Ok(())
    }
    fn record(&mut self, start: usize, html: &str, placement: Option<Placement>) {
        if !html.is_empty() {
            self.anchors.push(Anchor {
                line: start..self.text.len(),
                html: html.into(),
                placement,
                container: None,
            });
        }
    }
    pub fn flush(mut self, out: &mut String) {
        if self.anchors.is_empty() {
            out.push_str(&self.text);
            return;
        }
        // Hide TeX definitions from CommonMark while retaining all byte offsets.
        if self.math.is_empty() {
            locate(&self.text, &mut self.anchors);
        } else {
            let mut masked = self.text.as_bytes().to_vec();
            for range in self.math {
                for byte in &mut masked[range] {
                    if *byte != b'\n' {
                        *byte = b' ';
                    }
                }
            }
            // Each replaced range covers a complete UTF-8 block.
            locate(std::str::from_utf8(&masked).unwrap(), &mut self.anchors);
        }
        self.anchors.sort_by_key(Anchor::at);
        let mut last = 0;
        for anchor in self.anchors {
            let at = anchor.at();
            out.push_str(&self.text[last..at]);
            anchor.write(&self.text, out);
            last = at;
        }
        out.push_str(&self.text[last..]);
    }
}

fn after_line(text: &str, at: usize) -> usize {
    if text[..at].ends_with('\n') {
        at
    } else {
        text[at..].find('\n').map_or(text.len(), |i| at + i + 1)
    }
}
fn line_start(text: &str, at: usize) -> usize {
    text[..at].rfind('\n').map_or(0, |i| i + 1)
}

// Retain quote markers but replace list markers by their continuation indentation.
impl Container {
    fn continuation(self, text: &str) -> String {
        let (start, suffix) = match self {
            Self::Quote(at) => (at, "> ".to_owned()),
            Self::Item(at) => {
                let marker = text[at..].bytes().take_while(u8::is_ascii_digit).count() + 1;
                let pad = text[at + marker..]
                    .bytes()
                    .take_while(|b| matches!(b, b' ' | b'\t'))
                    .count();
                (
                    at,
                    " ".repeat(marker + if (1..=4).contains(&pad) { pad } else { 1 }),
                )
            }
        };
        let mut prefix: String = text[line_start(text, start)..start]
            .chars()
            .map(|c| if c == '>' || c == '\t' { c } else { ' ' })
            .collect();
        prefix.push_str(&suffix);
        prefix
    }
}

fn within<'a>(anchors: &'a mut [Anchor], span: &Range<usize>) -> &'a mut [Anchor] {
    let start = anchors.partition_point(|a| a.line.end < span.start);
    let len = anchors[start..].partition_point(|a| a.line.start < span.end);
    &mut anchors[start..start + len]
}

fn locate(text: &str, anchors: &mut [Anchor]) {
    let parser = Parser::new_ext(
        text,
        Options::ENABLE_TASKLISTS | Options::ENABLE_TABLES | Options::ENABLE_STRIKETHROUGH,
    );
    for (_, def) in parser.reference_definitions().iter() {
        let at = line_start(text, def.span.start);
        for a in within(anchors, &def.span) {
            a.placement = Some(Separate(at));
        }
    }
    let mut cursor = 0;
    let mut header_end = None;
    for (event, span) in parser.into_offset_iter() {
        let Some(next) = anchors.get(cursor) else {
            break;
        };
        if next.line.start >= span.end
            && !matches!(event, Event::Start(Tag::TableHead | Tag::TableCell))
        {
            continue;
        }
        let mut end = span.end;
        let standalone = match event {
            Event::Start(Tag::Item | Tag::BlockQuote(_)) => {
                let item = matches!(event, Event::Start(Tag::Item));
                let container = if item {
                    Container::Item(span.start)
                } else {
                    Container::Quote(span.start)
                };
                for a in within(&mut anchors[cursor..], &span) {
                    a.container = Some(container);
                    if item && a.line.start <= span.start {
                        let line = &text[span.start..a.line.end];
                        if line
                            .trim_end()
                            .trim_start_matches(|c: char| c.is_ascii_digit())
                            .len()
                            == 1
                        {
                            if !line.ends_with([' ', '\t']) {
                                a.html.insert(0, ' ');
                            }
                            a.placement = Some(Inline(a.line.end));
                        }
                    }
                }
                continue;
            }
            // GFM omits the delimiter row from the event stream. Its anchor
            // belongs in the first cell, even inside a quote or list.
            Event::Start(Tag::TableHead) => {
                header_end =
                    Some(span.end + text[span.end..].find('\n').unwrap_or(text.len() - span.end));
                continue;
            }
            Event::Start(Tag::TableCell) => {
                end = header_end.take().unwrap_or(span.end).max(span.start + 1);
                false
            }
            Event::Start(Tag::Heading { .. }) if !text[span.start..].starts_with('#') => false,
            Event::Start(Tag::CodeBlock(_) | Tag::HtmlBlock) | Event::Rule => true,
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
        let mut at = span.start;
        if standalone {
            at = line_start(text, at);
        } else if text.as_bytes()[..at]
            .iter()
            .rev()
            .take_while(|&&b| b == b'\\')
            .count()
            % 2
            == 1
        {
            at -= 1;
        }
        while cursor < anchors.len() && anchors[cursor].line.start < end {
            let a = &mut anchors[cursor];
            cursor += 1;
            if a.line.end < span.start {
                continue;
            }
            if standalone {
                // Before the marker the previous item still owns the line.
                // Never split the marker from a fence or loosen a tight list.
                a.placement = Some(match a.container {
                    Some(Container::Item(marker)) if marker >= at => {
                        Line(after_line(text, span.end))
                    }
                    Some(Container::Item(_))
                        if matches!(
                            event,
                            Event::Start(Tag::CodeBlock(CodeBlockKind::Fenced(_)))
                        ) =>
                    {
                        Line(at)
                    }
                    _ => Separate(at),
                });
            } else {
                a.placement.get_or_insert(Inline(at));
            }
        }
    }
}
