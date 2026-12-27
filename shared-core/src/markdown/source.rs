//! Parse supported delimiters from source ranges, never from the parser's normalized text.
use super::*;
use pulldown_cmark::{Event, Options, Parser, Tag};
use std::ops::Range;

struct Token {
    body: Range<usize>,
    key: &'static str,
    value: LoroValue,
}

#[derive(Default)]
pub(super) struct Inline {
    pub text: String,
    marks: Vec<Token>,
}

// Keep byte positions stable for CommonMark, including inside CJK text. Protect code
// first, then TeX and escapes so their punctuation never becomes emphasis or links.
pub(super) fn parse(input: &str) -> Inline {
    if !input
        .bytes()
        .any(|b| matches!(b, b'`' | b'\\' | b'$' | b'*' | b'_' | b'~' | b'=' | b'['))
    {
        return Inline {
            text: input.to_owned(),
            marks: vec![],
        };
    }
    let mut masked = input.as_bytes().to_vec();
    let mut skip = vec![false; input.len()];
    let mut tokens = vec![];
    let mut mark = |range: Range<usize>, left: usize, right: usize, key, value| {
        let body = range.start + left..range.end - right;
        skip[range.start..body.start].fill(true);
        skip[body.end..range.end].fill(true);
        tokens.push(Token { body, key, value });
    };
    let yes = LoroValue::Bool(true);
    // This is already a paragraph. Leading list indentation must not start a second block parse.
    let content = input.trim_start_matches([' ', '\t']);
    let indent = input.len() - content.len();
    let mut code = Parser::new(content)
        .into_offset_iter()
        .filter_map(|(e, r)| {
            matches!(e, Event::Code(_)).then_some(r.start + indent..r.end + indent)
        })
        .peekable();
    let mut previous_math = None;
    let mut i = 0;
    while i < input.len() {
        if code.peek().is_some_and(|r| r.start == i) {
            let r = code.next().unwrap();
            let n = input[r.clone()].bytes().take_while(|b| *b == b'`').count();
            i = r.end;
            masked[r.clone()].fill(b'x');
            if n > 1 && n <= 32 {
                mark(
                    r.clone(),
                    n,
                    n,
                    "mdSyntax",
                    input[r.start..r.start + n].into(),
                );
            }
            mark(r, n, n, "code", yes.clone());
            continue;
        }
        let limit = code.peek().map_or(input.len(), |r| r.start);
        let rest = &input[i..limit];
        if let Some((open, close, key)) = [
            (r"\(", r"\)", "math"),
            ("$", "$", "math"),
            ("==", "==", "highlight"),
        ]
        .into_iter()
        .find(|(open, _, _)| rest.starts_with(open))
        {
            let body = &rest[open.len()..];
            let end = body.match_indices(close).find(|(idx, _)| {
                body[..*idx]
                    .bytes()
                    .rev()
                    .take_while(|c| *c == b'\\')
                    .count()
                    % 2
                    == 0
            });
            if let Some((n, _)) = end {
                let inner = &body[..n];
                let tail = &body[n + close.len()..];
                if !inner.trim().is_empty()
                    && (open != "$"
                        || (inner.starts_with(char::is_whitespace)
                            == inner.ends_with(char::is_whitespace)
                            && !tail.starts_with(|c: char| c.is_ascii_digit())))
                {
                    let finish = limit - tail.len();
                    masked[i..finish].fill(b'x');
                    mark(
                        i..finish,
                        open.len(),
                        close.len(),
                        key,
                        if key == "highlight" {
                            0xffffdf80u32.into()
                        } else {
                            yes.clone()
                        },
                    );
                    if key == "math" {
                        // Loro coalesces adjacent equal runs. Distinguish alternating
                        // neighbours only when the boundary would otherwise disappear.
                        let alternate = previous_math == Some((i, open, false));
                        previous_math = Some((finish, open, alternate));
                        if alternate || open == r"\(" {
                            let syntax = match (open, alternate) {
                                ("$", _) => "adjacentDollar",
                                (_, true) => "adjacentParen",
                                _ => "paren",
                            };
                            mark(
                                i..finish,
                                open.len(),
                                close.len(),
                                "mdSyntax",
                                syntax.into(),
                            );
                        }
                    }
                    i = finish;
                    continue;
                }
            }
            if open == "$" && rest.starts_with("$$") {
                i += 2;
                continue;
            }
        }
        if rest.starts_with('\\') && rest.as_bytes().get(1).is_some_and(u8::is_ascii_punctuation) {
            masked[i..i + 2].fill(b'x');
            mark(i..i + 2, 1, 0, "mdSyntax", "escape".into());
            i += 2;
        } else {
            i += rest.chars().next().unwrap().len_utf8();
        }
    }
    let masked = std::str::from_utf8(&masked).expect("masked complete characters");
    for (event, r) in
        Parser::new_ext(&masked[indent..], Options::ENABLE_STRIKETHROUGH).into_offset_iter()
    {
        let r = r.start + indent..r.end + indent;
        match event {
            Event::Start(Tag::Strong) => mark(r, 2, 2, "bold", yes.clone()),
            Event::Start(Tag::Emphasis) => mark(r, 1, 1, "italic", yes.clone()),
            Event::Start(Tag::Strikethrough) if masked[r.clone()].starts_with("~~") => {
                mark(r, 2, 2, "strikethrough", yes.clone())
            }
            Event::Start(Tag::Link { dest_url, .. }) if schema::is_valid_link_target(&dest_url) => {
                if let Some((label, target)) = input[r.clone()].split_once("](")
                    && label.len() > 1
                    && label.starts_with('[')
                    && target.strip_suffix(')') == Some(&dest_url)
                {
                    mark(r, 1, target.len() + 2, "link", dest_url.to_string().into());
                }
            }
            _ => {}
        }
    }
    if tokens.is_empty() {
        return Inline {
            text: input.into(),
            marks: vec![],
        };
    }
    let mut offsets = vec![0; input.len() + 1];
    let mut text = String::new();
    let mut count = 0;
    for (pos, ch) in input.char_indices() {
        offsets[pos] = count;
        if !skip[pos] {
            text.push(ch);
            count += 1;
        }
    }
    offsets[input.len()] = count;
    for t in &mut tokens {
        t.body = offsets[t.body.start]..offsets[t.body.end];
    }
    tokens.retain(|t| !t.body.is_empty());
    Inline {
        text,
        marks: tokens,
    }
}

impl Inline {
    // Compare runs in scalar coordinates. A redundant unmark can win over a
    // concurrent formatter, even if the local user only appended punctuation.
    fn reconcile(&self, flow: &LoroText, p: &Projected) -> Result<()> {
        let mut offsets = vec![0];
        for (i, c) in p.block.text.chars().enumerate() {
            if c.len_utf16() == 2 {
                offsets.push(i);
            }
            offsets.push(i + 1);
        }
        for key in [
            "bold",
            "italic",
            "strikethrough",
            "highlight",
            "code",
            "math",
            "link",
            "mdSyntax",
        ] {
            let mut current = p
                .block
                .spans
                .iter()
                .filter_map(|s| {
                    let value = if key == "mdSyntax" {
                        Value::String(s.syntax.clone()?)
                    } else {
                        s.attrs.get(key)?.clone()
                    };
                    Some((offsets[s.start]..offsets[s.end], value))
                })
                .peekable();
            let mut wanted = self
                .marks
                .iter()
                .filter(|t| t.key == key)
                .collect::<Vec<_>>();
            wanted.sort_by_key(|t| t.body.start);
            let mut wanted = wanted.into_iter().peekable();
            let mut at = 0;
            loop {
                while current.peek().is_some_and(|(r, _)| r.end <= at) {
                    current.next();
                }
                while wanted.peek().is_some_and(|t| t.body.end <= at) {
                    wanted.next();
                }
                let edge = |r: &Range<usize>| if r.start > at { r.start } else { r.end };
                let Some(end) = current
                    .peek()
                    .map(|(r, _)| edge(r))
                    .into_iter()
                    .chain(wanted.peek().map(|t| edge(&t.body)))
                    .min()
                else {
                    break;
                };
                let old = current
                    .peek()
                    .filter(|(r, _)| r.start <= at)
                    .map(|(_, v)| v);
                let new = wanted
                    .peek()
                    .filter(|t| t.body.start <= at)
                    .map(|t| &t.value);
                if old != new.map(ToJson::to_json_value).as_ref() {
                    for range in p.selected(at, end) {
                        if let Some(value) = new {
                            flow.mark(range, key, value.clone())?;
                        } else {
                            flow.unmark(range, key)?;
                        }
                    }
                }
                at = end;
            }
        }
        Ok(())
    }

    pub fn insert(&self, flow: &LoroText, pos: usize, fresh: bool) -> Result<()> {
        if self.text.is_empty() {
            return Ok(());
        }
        flow.insert(pos, &self.text)?;
        if fresh {
            for key in [
                "bold",
                "italic",
                "strikethrough",
                "highlight",
                "code",
                "math",
                "link",
                "mdSyntax",
            ] {
                flow.unmark(pos..pos + self.text.chars().count(), key)?;
            }
        }
        for t in &self.marks {
            flow.mark(pos + t.body.start..pos + t.body.end, t.key, t.value.clone())?;
        }
        Ok(())
    }
}

pub(super) enum Line<'a> {
    Text(&'a str),
    Math(&'a str, bool),
    Code(&'a str, &'a str, Option<String>),
}
impl Line<'_> {
    pub fn insert(&self, flow: &LoroText, blocks: &LoroMap, pos: usize) -> Result<LoroMap> {
        match *self {
            Self::Text(line) => {
                let (kind, plain, checked, depth) = prefix(line);
                let mask = marker(flow, blocks, pos, kind, checked, depth)?;
                parse(plain).insert(flow, pos + 1, false)?;
                Ok(mask)
            }
            Self::Math(text, brackets) => {
                let (mask, m) = embed_marker(
                    flow,
                    blocks,
                    pos,
                    EmbedContent::MathBlock { text: text.into() },
                )?;
                if brackets {
                    m.insert("delimiter", "brackets")?;
                }
                Ok(mask)
            }
            Self::Code(language, text, ref syntax) => {
                let (mask, m) = embed_marker(
                    flow,
                    blocks,
                    pos,
                    EmbedContent::CodeBlock {
                        language: language.into(),
                        text: text.into(),
                    },
                )?;
                if let Some(s) = syntax {
                    m.insert("fence", s.as_str())?;
                }
                Ok(mask)
            }
        }
    }
}

fn opening(line: &str) -> Option<(&str, &str)> {
    let trimmed = line.trim_start_matches([' ', '\t']);
    let marker @ (b'`' | b'~') = *trimmed.as_bytes().first()? else {
        return None;
    };
    let ticks = trimmed.bytes().take_while(|b| *b == marker).count();
    (ticks >= 3 && !trimmed[ticks..].contains('`'))
        .then(|| line.split_at(line.len() - trimmed.len() + ticks))
}
pub(crate) fn valid_fence(s: &str) -> bool {
    let Some((a, b)) = s.split_once('\n') else {
        return false;
    };
    let Some((_, "")) = opening(a) else {
        return false;
    };
    let end = b.trim_matches([' ', '\t']);
    end.len() >= a.trim_start().len() && end.bytes().all(|c| c == a.trim_start().as_bytes()[0])
}

pub(super) fn lines(mut text: &str) -> Vec<Line<'_>> {
    let mut result = vec![];
    // A failed search already establishes the longest possible closer in the remaining suffix.
    let mut max_closer = [usize::MAX; 2];
    loop {
        let (line, next) = text
            .split_once('\n')
            .map_or((text, None), |(a, b)| (a, Some(b)));
        let mut used = line.len();
        let mut block = Line::Text(line);
        if let Some((open, close)) = [("$$", "$$"), (r"\[", r"\]")]
            .into_iter()
            .find(|(open, _)| line.starts_with(open))
        {
            if let Some((body, tail)) = text[open.len()..].split_once(close)
                && (tail.is_empty() || tail.starts_with('\n'))
                // An editor may save the paired lines before the first TeX keystroke.
                // Keep the body in one container so the next splice sees both delimiters.
                && (!body.trim().is_empty() || (body.starts_with('\n') && body.ends_with('\n')))
            {
                used = text.len() - tail.len();
                block = Line::Math(body, open == r"\[");
            }
        } else if let Some(code) = next
            && let Some((open, language)) = opening(line)
            && let marker = open.trim_start().as_bytes()[0]
            && open.trim_start().len() <= max_closer[usize::from(marker == b'~')]
        {
            let needed = open.trim_start().len();
            let mut longest = 0;
            let mut offset = 0;
            for closing in code.split('\n') {
                let ticks = closing.trim_matches([' ', '\t']);
                if ticks.bytes().all(|c| c == marker) {
                    longest = longest.max(ticks.len());
                }
                if longest >= needed {
                    let syntax =
                        (open != "```" || closing != "```").then(|| format!("{open}\n{closing}"));
                    block = Line::Code(
                        language,
                        code[..offset].strip_suffix('\n').unwrap_or(&code[..offset]),
                        syntax,
                    );
                    used = line.len() + 1 + offset + closing.len();
                    break;
                }
                offset += closing.len() + 1;
            }
            if longest < needed {
                max_closer[usize::from(marker == b'~')] = longest;
            }
        }
        result.push(block);
        if used == text.len() {
            break;
        }
        text = &text[used + 1..];
    }
    result
}

pub(super) fn list_marker(style: &Value, checked: bool, next: bool) -> Option<String> {
    let kind = style["listKind"].as_str()?;
    let depth = style["depth"]
        .as_u64()
        .unwrap_or_default()
        .min(MAX_DEPTH as u64);
    let mut token = "  ".repeat(depth as usize);
    match kind {
        "task" => token.push_str(if checked && !next { "- [x] " } else { "- [ ] " }),
        "ordered" => {
            let n = style["start"].as_i64().unwrap_or(1);
            token.push_str(&format!("{}. ", if next { n.checked_add(1)? } else { n }));
        }
        _ => token.push_str("- "),
    }
    Some(token)
}
impl Block {
    pub(super) fn list_marker(&self, next: bool) -> Option<String> {
        list_marker(&self.style, self.checked, next)
    }

    /// Source offsets are measured in UTF-16. Store only delimiters in the bridge
    /// projection, so neither text nor embedded resources need a second copy.
    pub(super) fn delimiters(&self) -> Vec<(usize, String)> {
        let mut tokens = Vec::new();
        let mut push = |at: usize, text: &str| {
            if !text.is_empty() {
                tokens.push((at, text.to_owned()));
            }
        };
        match self.kind.as_str() {
            "mathBlock" => {
                let (open, close) = if self.syntax.as_deref() == Some("brackets") {
                    (r"\[", r"\]")
                } else {
                    ("$$", "$$")
                };
                push(0, open);
                push(self.text.encode_utf16().count(), close);
                return tokens;
            }
            "codeBlock" => {
                if let Some((open, close)) = self.syntax.as_deref().and_then(|s| s.split_once('\n'))
                {
                    push(
                        0,
                        &format!(
                            "{open}{}\n",
                            self.style["language"].as_str().unwrap_or_default()
                        ),
                    );
                    push(self.text.encode_utf16().count(), &format!("\n{close}"));
                    return tokens;
                }
                let fence = "`".repeat(
                    3.max(
                        self.text
                            .lines()
                            .map(|s| s.bytes().take_while(|b| *b == b'`').count() + 1)
                            .max()
                            .unwrap_or_default(),
                    ),
                );
                push(
                    0,
                    &format!(
                        "{fence}{}\n",
                        self.style["language"].as_str().unwrap_or_default()
                    ),
                );
                push(self.text.encode_utf16().count(), &format!("\n{fence}"));
                return tokens;
            }
            "textBlock" => {}
            _ => return tokens,
        }
        let prefix = match self.style["type"].as_str().unwrap_or_default() {
            "heading" => format!(
                "{} ",
                "#".repeat(self.style["level"].as_u64().unwrap_or(1).min(6) as usize)
            ),
            "listItem" => self.list_marker(false).unwrap_or_default(),
            _ if self.style["quoteDepth"].as_u64().unwrap_or(0) > 0 => "> ".into(),
            _ => String::new(),
        };
        push(0, &prefix);
        let mut active: Vec<(String, String)> = Vec::new();
        let mut chars = self.text.chars();
        let mut cursor = 0;
        let mut last = 0;
        for span in &self.spans {
            let a = &span.attrs;
            let paren = matches!(span.syntax.as_deref(), Some("paren" | "adjacentParen"));
            let mut fence = 1;
            if a["code"] == true {
                if let Some(ticks) = span.syntax.as_deref().filter(|s| s.starts_with('`')) {
                    fence = ticks.len();
                }
                let mut run = 0;
                while cursor < span.end {
                    let Some(c) = chars.next() else { break };
                    if cursor >= span.start && c == '`' {
                        run += 1;
                        fence = fence.max(run + 1);
                    } else {
                        run = 0;
                    }
                    cursor += c.len_utf16();
                }
            }
            let ticks = "`".repeat(fence);
            let tags = [
                (a["link"].is_string(), "[", "]"),
                (a["bold"] == true, "**", "**"),
                (a["italic"] == true, "*", "*"),
                (a["strikethrough"] == true, "~~", "~~"),
                (a["highlight"].is_number(), "==", "=="),
                (a["code"] == true, ticks.as_str(), ticks.as_str()),
                (
                    a["math"] == true && a["code"] != true,
                    if paren { r"\(" } else { "$" },
                    if paren { r"\)" } else { "$" },
                ),
            ];
            let wanted = tags
                .into_iter()
                .filter(|t| t.0)
                .map(|(_, open, close)| {
                    let close = if open == "[" {
                        format!("]({})", a["link"].as_str().unwrap())
                    } else {
                        close.to_string()
                    };
                    (open.to_owned(), close)
                })
                .collect::<Vec<_>>();
            let common = if last == span.start {
                active
                    .iter()
                    .zip(&wanted)
                    .take_while(|(a, b)| a == b && !matches!(a.0.as_str(), "$" | r"\("))
                    .count()
            } else {
                0
            };
            for (_, close) in active[common..].iter().rev() {
                push(last, close);
            }
            for (open, _) in &wanted[common..] {
                push(span.start, open);
            }
            if span.syntax.as_deref() == Some("escape") {
                for at in span.start..span.end {
                    push(at, "\\");
                }
            }
            active = wanted;
            last = span.end;
        }
        for (_, close) in active.iter().rev() {
            push(last, close);
        }
        tokens
    }
    pub fn markdown_source(&self) -> Option<String> {
        if matches!(self.kind.as_str(), "inkBlock" | "imageBlock") {
            return None;
        }
        let mut out = String::new();
        let mut chars = self.text.chars();
        let mut pos = 0;
        for (at, delimiter) in &self.delimiters {
            while pos < *at {
                let ch = chars.next()?;
                out.push(ch);
                pos += ch.len_utf16();
            }
            out.push_str(delimiter);
        }
        out.extend(chars);
        Some(out)
    }
}

fn byte_offset(text: &str, offset: usize) -> Result<usize> {
    let count = boundary(text, offset)?;
    Ok(text
        .char_indices()
        .nth(count)
        .map_or(text.len(), |(i, _)| i))
}

impl NoteDoc {
    pub(super) fn replace_source(
        &mut self,
        id: Uuid,
        mut from: SourcePoint,
        to: SourcePoint,
        text: &str,
    ) -> Result<Patch> {
        let unit = self.unit(id)?;
        if !section(&unit)?.is_empty() {
            return Err(Error::HiddenPage(id));
        }
        let flow = schema::child_text(&unit, "flow")?;
        let blocks = schema::child_map(&unit, "blocks")?;
        let mut projected = project(&unit, None)?;
        // An atomic block at either edge has no neighbouring paragraph. Treat a
        // newline at that boundary as insertion into a virtual empty paragraph.
        let mut to = to;
        let mut text = text;
        let boundary = from.block == to.block
            && from.offset == to.offset
            && projected
                .get(from.block)
                .is_some_and(|p| matches!(p.block.kind.as_str(), "imageBlock" | "inkBlock"));
        if boundary {
            let pos = match (from.block, from.offset) {
                (0, 0) => {
                    text = text
                        .strip_suffix('\n')
                        .ok_or(Error::Invalid("expected line break"))?;
                    projected[0].marker
                }
                (i, 1) if i + 1 == projected.len() => {
                    text = text
                        .strip_prefix('\n')
                        .ok_or(Error::Invalid("expected line break"))?;
                    from = SourcePoint {
                        block: i + 1,
                        offset: 0,
                    };
                    to = SourcePoint {
                        block: i + 1,
                        offset: 0,
                    };
                    projected[i].end
                }
                _ => return Err(Error::Invalid("atomic boundary")),
            };
            projected.insert(from.block, Projected::new(None, pos));
        }
        let selected = projected
            .get(from.block..=to.block)
            .filter(|s| !s.is_empty())
            .ok_or(Error::Invalid("source range"))?;
        if from.block == to.block && from.offset > to.offset {
            return Err(Error::Invalid("source order"));
        }
        let first = &selected[0].block;
        let last = &selected[selected.len() - 1].block;
        let left = first
            .markdown_source()
            .ok_or(Error::Invalid("atomic block"))?;
        let right = last
            .markdown_source()
            .ok_or(Error::Invalid("atomic block"))?;
        let before = &left[..byte_offset(&left, from.offset)?];
        let after = &right[byte_offset(&right, to.offset)?..];
        let mut input = format!(
            "{before}{}{after}",
            text.replace("\r\n", "\n").replace('\r', "\n")
        );
        // A closing delimiter may be typed several commits after its opener.
        // Only pull preceding text into this transaction if it forms a complete block.
        if input
            .lines()
            .any(|s| s.ends_with("$$") || s.ends_with(r"\]") || opening(s).is_some())
        {
            for i in (0..from.block).rev() {
                let b = &projected[i].block;
                if b.kind != "textBlock" {
                    break;
                }
                let open = b.markdown_source().unwrap();
                if !["$$", r"\["].iter().any(|d| open.starts_with(d)) && opening(&open).is_none() {
                    continue;
                }
                let mut candidate = open;
                for part in &projected[i + 1..from.block] {
                    candidate.push('\n');
                    candidate.push_str(&part.block.markdown_source().unwrap());
                }
                candidate.push('\n');
                candidate.push_str(&input);
                if !matches!(lines(&candidate).first(), Some(Line::Text(_))) {
                    input = candidate;
                    from = SourcePoint {
                        block: i,
                        offset: 0,
                    };
                }
                break;
            }
        }
        let old = &projected[from.block..=to.block];
        let first = &old[0].block;
        let unchanged = !boundary && old.len() == 1 && input == left;
        let trailing = projected.len() - to.block - 1;
        let lines = lines(&input);
        let refresh = old.iter().any(|p| p.block.kind == "imageBlock");
        self.edit(refresh, |doc| {
            if unchanged {
                return Ok(());
            }
            // Retain the original TeX/code text container, including its concurrent edits.
            if let [line] = lines.as_slice()
                && old.len() == 1
            {
                let field = match (line, first.kind.as_str()) {
                    (Line::Math(body, brackets), "mathBlock") => {
                        let m = record(&blocks, first.id.unwrap())?;
                        if *brackets != first.syntax.is_some() {
                            if *brackets {
                                m.insert("delimiter", "brackets")?;
                            } else {
                                m.delete("delimiter")?;
                            }
                        }
                        Some((schema::child_text(&m, "latex")?, body))
                    }
                    (Line::Code(lang, body, syntax), "codeBlock") => {
                        let m = record(&blocks, first.id.unwrap())?;
                        if syntax != &first.syntax {
                            if let Some(s) = syntax {
                                m.insert("fence", s.as_str())?;
                            } else {
                                m.delete("fence")?;
                            }
                        }
                        if first.style["language"] != *lang {
                            m.insert("language", *lang)?;
                        }
                        Some((schema::child_text(&m, "code")?, body))
                    }
                    _ => None,
                };
                if let Some((field, body)) = field {
                    let (a, b, part) = diff(&first.text, body);
                    if b > a {
                        field.delete(a, b - a)?;
                    }
                    if !part.is_empty() {
                        field.insert(a, part)?;
                    }
                    return Ok(());
                }
            }
            let mut created = vec![];
            let mut paragraphs = vec![];
            let mut keep = vec![];
            // Put new markers before the surviving suffix. Splitting a paragraph leaves
            // the suffix's original Loro characters on the right side of the marker.
            let mut pos = old[old.len() - 1].end;
            for (i, line) in lines.iter().enumerate().rev() {
                if let Line::Text(raw) = line {
                    let (kind, plain, checked, depth) = prefix(raw);
                    let parsed = parse(plain);
                    let retain = if i == 0 && first.kind == "textBlock" {
                        first.id
                    } else if i + 1 == lines.len() && old.len() > 1 && last.kind == "textBlock" {
                        last.id
                    } else {
                        None
                    };
                    if let Some(key) = retain {
                        keep.push(key);
                        if i > 0 {
                            pos = old.last().unwrap().marker;
                        }
                    } else {
                        if i + 1 == lines.len() && last.kind == "textBlock" {
                            let suffix = last
                                .text
                                .chars()
                                .rev()
                                .zip(parsed.text.chars().rev())
                                .take_while(|(a, b)| a == b)
                                .count();
                            let limit = if old.len() == 1 && lines.len() > 1 {
                                after.chars().count()
                            } else {
                                suffix
                            };
                            pos = old
                                .last()
                                .unwrap()
                                .raw(last.text.chars().count() - suffix.min(limit));
                        }
                        created.push(marker(&flow, &blocks, pos, kind, checked, depth)?);
                    }
                    paragraphs.push((i, kind, checked, depth, parsed));
                } else {
                    created.push(line.insert(&flow, &blocks, pos)?);
                }
            }
            if !created.is_empty() {
                doc.set_next_commit_origin("init");
                doc.commit();
                for mask in created {
                    mask.delete("init")?;
                }
            }
            // Non-text replacements consume any ordinary flow characters as well.
            if !matches!(lines.first(), Some(Line::Text(_)))
                || first.kind != "textBlock"
                || first.id.is_none()
            {
                for p in old.iter().rev() {
                    if p.block.id.is_some_and(|key| keep.contains(&key)) {
                        continue;
                    }
                    for range in p.ranges.iter().rev() {
                        let end = range.end.min(pos);
                        if end > range.start {
                            flow.delete(range.start, end - range.start)?;
                        }
                    }
                }
            }
            for p in old {
                if let Some(key) = p.block.id
                    && !keep.contains(&key)
                {
                    schema::child_map(&record(&blocks, key)?, "hiddenBy")?
                        .insert(&Uuid::now_v7().to_string(), true)?;
                }
            }
            let changed_structure = old.len() != 1 || lines.len() != 1 || keep.is_empty();
            let revised = if changed_structure {
                Some(project(&unit, None)?)
            } else {
                None
            };
            let current = revised.as_ref().unwrap_or(&projected);
            let mut formatted = Vec::new();
            for (i, kind, checked, depth, parsed) in paragraphs {
                let p = current
                    .get(from.block + i)
                    .filter(|p| p.block.kind == "textBlock")
                    .ok_or(Error::Invalid("replacement paragraph"))?;
                let m = record(
                    &blocks,
                    p.block.id.ok_or(Error::Invalid("replacement marker"))?,
                )?;
                let value = style(kind, depth)?;
                let same_quote =
                    kind == "quote" && p.block.style["quoteDepth"].as_u64().unwrap_or(0) > 0;
                if !same_quote
                    && p.block.style != value.to_json_value()
                    && m.get_value()["style"] != value
                {
                    m.insert("style", value)?;
                }
                if kind == "task" && checked != p.block.checked {
                    m.insert("checked", checked)?;
                }
                let (a, b, part) =
                    if !changed_structure && left == first.text && input == parsed.text {
                        (
                            before.chars().count(),
                            first.text.chars().count() - after.chars().count(),
                            &input[before.len()..input.len() - after.len()],
                        )
                    } else {
                        diff(&p.block.text, &parsed.text)
                    };
                let at = p.raw(a);
                for range in p.selected(a, b).into_iter().rev() {
                    flow.delete(range.start, range.len())?;
                }
                if !part.is_empty() {
                    flow.insert(at, part)?;
                }
                if !p.block.spans.is_empty() || !parsed.marks.is_empty() {
                    formatted.push((i, parsed));
                }
            }
            if !formatted.is_empty() {
                let next = project(&unit, None)?;
                for (i, parsed) in formatted {
                    let p = &next[from.block + i];
                    parsed.reconcile(&flow, p)?;
                }
            }
            Ok(())
        })?;
        let mut removed = vec![];
        let mut blocks = project(&unit, Some(&mut removed))?
            .into_iter()
            .map(|p| p.block)
            .collect::<Vec<_>>();
        let source_hash = fingerprint(&blocks)?;
        // A delimiter edit can restyle a whole table without touching its text.
        let start = (0..from.block)
            .find(|&i| projected[i].block.style != blocks[i].style)
            .unwrap_or(from.block);
        let end = blocks.len()
            - (0..trailing)
                .find(|&i| {
                    projected[projected.len() - 1 - i].block.style
                        != blocks[blocks.len() - 1 - i].style
                })
                .unwrap_or(trailing);

        Ok(Patch {
            id,
            start,
            delete_count: old.len() - usize::from(boundary) + from.block - start + end
                - (blocks.len() - trailing),
            blocks: blocks.drain(start..end).collect(),
            removed,
            source_hash,
        })
    }
}
