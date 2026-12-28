use serde_json::Value;
use shared_core::{ExportUnit, Uuid, markdown::Block};
use std::collections::HashSet;

// Keep generated anchors out of unreferenced paragraphs and list/table boundaries.
pub(super) struct Links(HashSet<String>);
impl Links {
    pub fn new(units: &[ExportUnit]) -> Self {
        let mut targets = HashSet::new();
        let mut refs = HashSet::new();
        for unit in units {
            let id = match unit {
                ExportUnit::Page(p, _) => p.unit_id,
                ExportUnit::Markdown { section, .. } => {
                    for b in &section.blocks {
                        if let Some(id) = b.id {
                            targets.insert(format!("#block:{id}"));
                        }
                        for link in b
                            .spans
                            .iter()
                            .filter_map(|s| s.attrs["link"].as_str())
                            .chain(
                                marks(b)
                                    .filter(|m| m[2] == "link")
                                    .filter_map(|m| m[3].as_str()),
                            )
                        {
                            if link.starts_with('#') {
                                refs.insert(link);
                            }
                        }
                    }
                    section.id
                }
            };
            targets.insert(format!("#unit:{id}"));
        }
        targets.retain(|s| refs.contains(s.as_str()));
        Self(targets)
    }
    pub fn anchor(&self, kind: &str, id: Uuid) -> String {
        if self.0.contains(&format!("#{kind}:{id}")) {
            format!(r#"<a id="{kind}-{id}"></a>"#)
        } else {
            String::new()
        }
    }
    fn href(&self, link: &str) -> Option<String> {
        if link.starts_with('#') {
            return self.0.contains(link).then(|| link.replace(':', "-"));
        }
        let mut url = String::new();
        for ch in link.chars() {
            if ch.is_control() || ch.is_whitespace() || "()<>\\\"|".contains(ch) {
                for byte in ch.encode_utf8(&mut [0; 4]).as_bytes() {
                    url.push_str(&format!("%{byte:02X}"));
                }
            } else {
                url.push(ch);
            }
        }
        Some(url)
    }
}
fn marks(b: &Block) -> impl Iterator<Item = &Value> {
    b.style["marks"].as_array().into_iter().flatten()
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
fn ticks(text: &str, min: usize) -> String {
    let mut longest = 0;
    let mut run = 0;
    for b in text.bytes() {
        if b == b'`' {
            run += 1;
            longest = longest.max(run);
        } else {
            run = 0;
        }
    }
    "`".repeat(min.max(longest + 1))
}
fn code(s: &str, lang: &str) -> String {
    let lang = if lang
        .chars()
        .all(|c| c.is_ascii_alphanumeric() || "+-_.#".contains(c))
    {
        lang
    } else {
        ""
    };
    let fence = ticks(s, 3);
    format!("{fence}{lang}\n{s}\n{fence}")
}
fn literal(out: &mut String, text: &str) {
    let t = ticks(text, 1);
    let pad = if text.starts_with('`')
        || text.ends_with('`')
        || (text.starts_with(' ') && text.ends_with(' ') && !text.trim().is_empty())
    {
        " "
    } else {
        ""
    };
    out.push_str(&format!("{t}{pad}{text}{pad}{t}"));
}
fn inline(b: &Block, links: &Links, table: bool) -> String {
    // Projected span offsets, including presentation-only marks, are UTF-16.
    let mut cuts = vec![0, b.text.encode_utf16().count()];
    for s in &b.spans {
        cuts.extend([s.start, s.end]);
    }
    // Use the same UTF-16 cell boundaries as the editor. Formatting may
    // span several cells, but Markdown delimiters cannot cross a separator.
    let cells = b.style["cells"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|cell| Some((cell[0].as_u64()? as usize, cell[1].as_u64()? as usize)));
    for (start, end) in cells.clone() {
        cuts.extend([start, end]);
    }
    let mut cells = cells.peekable();
    let mut marks = marks(b).collect::<Vec<_>>();
    let offset = |m: &Value, i: usize| m[i].as_u64().unwrap_or_default() as usize;
    for m in &marks {
        cuts.extend([offset(m, 0), offset(m, 1)]);
    }
    marks.sort_by_key(|m| offset(m, 0));
    cuts.sort_unstable();
    cuts.dedup();
    let mut pending = marks.into_iter().peekable();
    let mut active: Vec<&Value> = vec![];
    let mut spans = b.spans.iter().peekable();
    let mut out = String::new();
    let mut tags: Vec<(&str, String)> = vec![];
    let mut bytes = 0;
    let mut pos = 0;
    let mut chars = b.text.chars();
    for cut in cuts.windows(2) {
        let (start, end) = (cut[0], cut[1]);
        let from = bytes;
        while pos < end {
            let Some(c) = chars.next() else { break };
            pos += c.len_utf16();
            bytes += c.len_utf8();
        }
        let text = &b.text[from..bytes];
        if table {
            while cells.peek().is_some_and(|&(_, z)| z <= start) {
                cells.next();
            }
            if !cells.peek().is_some_and(|&(a, _)| a <= start) {
                for (_, close) in tags.drain(..).rev() {
                    out.push_str(&close);
                }
                out.push_str(text);
                continue;
            }
        }
        while spans.peek().is_some_and(|s| s.end <= start) {
            spans.next();
        }
        let span = spans.peek().filter(|s| s.start <= start);
        let attrs = span.map_or(&Value::Null, |s| &s.attrs);
        active.retain(|m| offset(m, 1) > start);
        while pending.peek().is_some_and(|m| offset(m, 0) <= start) {
            active.push(pending.next().unwrap());
        }
        let has = |name: &str| attrs[name] == true || active.iter().any(|m| m[2] == name);
        if has("hidden") {
            continue;
        }
        let mut next = vec![];
        let link = attrs["link"].as_str().or_else(|| {
            active
                .iter()
                .find(|m| m[2] == "link")
                .and_then(|m| m[3].as_str())
        });
        if let Some(href) = link.and_then(|l| links.href(l)) {
            next.push(("[", format!("]({href})")));
        }
        for (key, tag) in [
            ("bold", "**"),
            ("italic", "*"),
            ("strikethrough", "~~"),
            ("sup", "^"),
            ("sub", "~"),
        ] {
            if has(key) {
                next.push((tag, tag.into()));
            }
        }
        if attrs["highlight"].is_number() {
            next.push(("==", "==".into()));
        }
        if has("underline") {
            next.push(("<u>", "</u>".into()));
        }
        let keep = tags.iter().zip(&next).take_while(|(a, b)| a == b).count();
        for (_, close) in tags.drain(keep..).rev() {
            out.push_str(&close);
        }
        for (open, _) in &next[keep..] {
            out.push_str(open);
        }
        tags = next;
        if has("lineBreak") {
            out.push_str("<br>");
        } else if has("code")
            // A GFM table splits bare pipes before parsing math. Escaping one
            // inside LaTeX would change its meaning, so preserve the source as code.
            || has("math") && (text.contains(['$', '\n']) || out.ends_with('$') || table && text.contains('|'))
        {
            if table {
                literal(&mut out, &text.replace('|', "\\|"));
            } else {
                literal(&mut out, text);
            }
        } else if has("math") {
            out.push('$');
            out.push_str(text);
            out.push('$');
        } else {
            escape(&mut out, text);
        }
    }
    for (_, close) in tags.into_iter().rev() {
        out.push_str(&close);
    }
    out
}

#[derive(Default)]
pub(super) struct Lines {
    widths: Vec<usize>,
    previous_table: bool,
}
impl Lines {
    pub fn push(
        &mut self,
        out: &mut String,
        b: &Block,
        links: &Links,
        anchor: &str,
        asset: Option<&str>,
    ) {
        let style = &b.style;
        let kind = style["type"].as_str().unwrap_or_default();
        let table = matches!(kind, "tableHead" | "tableRow" | "tableDelimiter");
        let list = kind == "listItem";
        if !out.ends_with("\n\n")
            && !(table && self.previous_table && kind != "tableHead"
                || list && !self.widths.is_empty())
        {
            out.push('\n');
        }
        self.previous_table = table;
        if !list {
            self.widths.clear();
        }
        let mut body = match b.kind.as_str() {
            "imageBlock" => image(&b.text, asset.unwrap()),
            "inkBlock" => image("手写推导", asset.unwrap()),
            "mathBlock"
                if b.text.contains("$$") || b.text.ends_with('$') || b.text.starts_with('$') =>
            {
                code(&b.text, "latex")
            }
            "mathBlock" => format!("$$\n{}\n$$", b.text.trim_matches('\n')),
            "codeBlock" => code(&b.text, b.style["language"].as_str().unwrap_or_default()),
            _ if kind == "rule" => "---".into(),
            _ if kind == "setext" => String::new(),
            _ => inline(b, links, table),
        };
        if kind == "paragraph" {
            // Literal punctuation at the start of a paragraph must not create a list.
            let line = body.trim_start();
            let rest = line.trim_start_matches(|c: char| c.is_ascii_digit());
            if (rest.len() == line.len() && line.starts_with(['+', '-'])
                || rest.len() < line.len() && rest.starts_with(['.', ')']))
                && rest[1..].starts_with(char::is_whitespace)
            {
                body.insert(body.len() - rest.len(), '\\');
            }
        }
        if list {
            let depth =
                (style["depth"].as_u64().unwrap_or_default() as usize).min(self.widths.len());
            self.widths.truncate(depth);
            let marker = match style["listKind"].as_str() {
                Some("ordered") => format!("{}. ", style["start"].as_u64().unwrap_or(1)),
                Some("task") if b.checked => "- [x] ".into(),
                Some("task") => "- [ ] ".into(),
                _ => "- ".into(),
            };
            out.push_str(&" ".repeat(self.widths.iter().sum()));
            out.push_str(&marker);
            self.widths.push(if marker.starts_with('-') {
                2
            } else {
                marker.len()
            });
        } else if kind == "heading" {
            out.push_str(&"#".repeat(style["level"].as_u64().unwrap_or(1) as usize));
            out.push(' ');
        }
        let quote = "> ".repeat(style["quoteDepth"].as_u64().unwrap_or(0).min(64) as usize);
        out.push_str(&quote);
        if table && !anchor.is_empty() && body.starts_with('|') && kind != "tableDelimiter" {
            out.push('|');
            out.push_str(anchor);
            out.push_str(&body[1..]);
            out.push('\n');
            return;
        }
        out.push_str(anchor);
        if !anchor.is_empty() && (b.kind != "textBlock" || kind == "rule") {
            out.push_str("\n\n");
        }
        out.push_str(&body.replace('\n', &format!("\n{quote}")));
        out.push('\n');
    }
}
