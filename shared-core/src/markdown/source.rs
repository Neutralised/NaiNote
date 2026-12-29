//! Parse supported delimiters from source ranges, never from the parser's normalized text.
use super::*;
use pulldown_cmark::{Event, Options, Parser, Tag};
use std::{collections::HashMap, ops::Range};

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

    pub fn insert(&self, flow: &LoroText, pos: usize) -> Result<()> {
        if self.text.is_empty() {
            return Ok(());
        }
        flow.insert(pos, &self.text)?;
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
    fn matches(&self, block: &Block) -> bool {
        matches!(
            (self, block.kind.as_str()),
            (Self::Code(..), "codeBlock")
                | (Self::Math(..), "mathBlock")
                | (Self::Text(_), "textBlock")
        )
    }

    fn body(&self) -> Option<(&'static str, &str)> {
        match self {
            Self::Math(body, _) => Some(("mathBlock", body)),
            Self::Code(_, body, _) => Some(("codeBlock", body)),
            Self::Text(_) => None,
        }
    }

    fn update(&self, blocks: &LoroMap, old: &Block) -> Result<()> {
        let m = record(blocks, old.id.unwrap())?;
        let (field, body) = match self {
            Self::Math(body, brackets) => {
                if *brackets != old.syntax.is_some() {
                    if *brackets {
                        m.insert("delimiter", "brackets")?;
                    } else {
                        m.delete("delimiter")?;
                    }
                }
                (schema::child_text(&m, "latex")?, body)
            }
            Self::Code(lang, body, syntax) => {
                if syntax != &old.syntax {
                    if let Some(s) = syntax {
                        m.insert("fence", s.as_str())?;
                    } else {
                        m.delete("fence")?;
                    }
                }
                if old.style["language"] != *lang {
                    m.insert("language", *lang)?;
                }
                (schema::child_text(&m, "code")?, body)
            }
            Self::Text(_) => unreachable!(),
        };
        replace_text(&field, &old.text, body)
    }

    pub fn insert(&self, flow: &LoroText, blocks: &LoroMap, pos: usize) -> Result<LoroMap> {
        match *self {
            Self::Text(line) => {
                let (kind, plain, checked, depth) = prefix(line);
                let mask = marker(flow, blocks, pos, kind, checked, depth)?;
                parse(plain).insert(flow, pos + 1)?;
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

// Match unchanged code and math by body, independently of fence or language edits.
// Only unique, ordered matches split the splice into smaller replacements.
fn align(old: &[Projected], lines: &[Line<'_>]) -> Vec<Option<usize>> {
    let key = |j: usize| (old[j].block.kind.as_str(), old[j].block.text.as_str());
    let mut positions = HashMap::new();
    for (j, p) in old.iter().enumerate() {
        if matches!(p.block.kind.as_str(), "mathBlock" | "codeBlock") {
            positions
                .entry(key(j))
                .and_modify(|v| *v = None)
                .or_insert(Some((j, 0)));
        }
    }
    for body in lines.iter().filter_map(Line::body) {
        if let Some(Some((_, count))) = positions.get_mut(&body) {
            *count += 1;
        }
    }
    let anchors =
        lines
            .iter()
            .enumerate()
            .filter_map(|(i, line)| match positions.get(&line.body()?)? {
                Some((j, 1)) => Some((i, *j)),
                _ => None,
            });
    let mut matched = vec![None; lines.len()];
    let reuse = |j: usize| old[j].block.id.map(|_| j);
    let mut new_start = 0;
    let mut old_start = 0;
    for (i, j) in anchors.chain([(lines.len(), old.len())]) {
        if j < old_start {
            continue;
        }
        let new = new_start..i;
        let previous = old_start..j;
        let pairs = new.clone().zip(previous.clone());
        if new.len() == previous.len()
            && pairs.clone().all(|(x, y)| lines[x].matches(&old[y].block))
        {
            for (x, y) in pairs {
                matched[x] = reuse(y);
            }
        } else if !new.is_empty() && !previous.is_empty() {
            // Repeated bodies are ambiguous. Prefer the nearest equal copy at each
            // edge over giving an unrelated new block the old container.
            let left = new
                .clone()
                .find(|&x| lines[x].body() == Some(key(old_start)));
            let right = new.clone().rfind(|&x| lines[x].body() == Some(key(j - 1)));
            let x = left.unwrap_or(new_start);
            let y = right.unwrap_or(i - 1);
            if lines[x].matches(&old[old_start].block)
                && (x < y || left.is_some() || right.is_none())
            {
                matched[x] = reuse(old_start);
            }
            if (matched[x].is_none() || (previous.len() > 1 && x < y))
                && lines[y].matches(&old[j - 1].block)
            {
                matched[y] = reuse(j - 1);
            }
        }
        if i < lines.len() {
            matched[i] = Some(j);
        }
        new_start = i + 1;
        old_start = j + 1;
    }
    matched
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
fn closing_width(line: &str, marker: u8) -> usize {
    let ticks = line.trim_matches([' ', '\t']);
    if ticks.bytes().all(|c| c == marker) {
        ticks.len()
    } else {
        0
    }
}

pub(crate) fn valid_fence(s: &str) -> bool {
    let Some((a, b)) = s.split_once('\n') else {
        return false;
    };
    let Some((_, "")) = opening(a) else {
        return false;
    };
    let start = a.trim_start();
    closing_width(b, start.as_bytes()[0]) >= start.len()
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
                longest = longest.max(closing_width(closing, marker));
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
                let (open, close) = self
                    .syntax
                    .as_deref()
                    .and_then(|s| s.split_once('\n'))
                    .unwrap_or(("```", "```"));
                // Two individually valid edits can merge into a closing line in the body.
                // Grow only the delimiters that would no longer round-trip.
                let ticks = open.trim_start();
                let marker = ticks.as_bytes()[0];
                let width = self
                    .text
                    .lines()
                    .map(|s| closing_width(s, marker) + 1)
                    .max()
                    .unwrap_or(0)
                    .max(ticks.len());
                let extra = |n: usize| ticks[..1].repeat(width.saturating_sub(n));
                let language = self.style["language"].as_str().unwrap_or_default();
                push(0, &format!("{open}{}{language}\n", extra(ticks.len())));
                let close_ticks = close.trim_start();
                let indent = &close[..close.len() - close_ticks.len()];
                push(
                    self.text.encode_utf16().count(),
                    &format!(
                        "\n{indent}{}{close_ticks}",
                        extra(close_ticks.trim_end().len())
                    ),
                );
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
        // Cache run ends so nested marks never rescan a long outer run.
        let mut ends = [0usize; 5];
        for (index, span) in self.spans.iter().enumerate() {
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
            let mut wanted = tags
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
            // A nested mark must not close and reopen its enclosing mark. Keep
            // the active prefix even if the new tag comes first in `tags`.
            if last == span.start {
                for (i, tag) in active.iter().enumerate() {
                    let Some(j) = wanted.iter().position(|item| item == tag) else {
                        break;
                    };
                    wanted[i..=j].rotate_right(1);
                }
            }
            let common = if last == span.start {
                active
                    .iter()
                    .zip(&wanted)
                    .take_while(|(a, b)| a == b && !matches!(a.0.as_str(), "$" | r"\("))
                    .count()
            } else {
                0
            };
            // At a shared start the longest run is the outermost. Stable
            // ordering preserves canonical delimiters for identical ranges.
            if wanted.len() > common + 1 {
                wanted[common..].sort_by_key(|(tag, _)| {
                    let (slot, key) = match tag.as_str() {
                        "[" => (0, "link"),
                        "**" => (1, "bold"),
                        "*" => (2, "italic"),
                        "~~" => (3, "strikethrough"),
                        "==" => (4, "highlight"),
                        _ => return std::cmp::Reverse(span.end),
                    };
                    let end = &mut ends[slot];
                    if *end < span.end {
                        *end = span.end;
                        for next in &self.spans[index + 1..] {
                            if next.start != *end || next.attrs[key] != a[key] {
                                break;
                            }
                            *end = next.end;
                        }
                    }
                    std::cmp::Reverse(*end)
                });
            }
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
    /// GFM parses each cell separately. Keep the editor projection intact and
    /// close cross-cell styles only on the disposable export view.
    pub(super) fn prepare_table_source(&mut self) {
        let Some(cells) = self.style["cells"].as_array() else {
            return;
        };
        let mut cells = cells
            .iter()
            .filter_map(|c| Some((c[0].as_u64()? as usize, c[1].as_u64()? as usize)))
            .peekable();
        let mut fragments = Vec::new();
        for span in &self.spans {
            while let Some(&(start, end)) = cells.peek() {
                if start >= span.end {
                    break;
                }
                let a = start.max(span.start);
                let z = end.min(span.end);
                if a < z {
                    fragments.push(Span {
                        start: a,
                        end: z,
                        ..span.clone()
                    });
                }
                if end >= span.end {
                    break;
                }
                cells.next();
            }
        }
        if fragments != self.spans {
            self.spans = fragments;
            self.delimiters = self.delimiters();
        }
        let mut spans = self.spans.iter().peekable();
        let mut pos = 0;
        let mut escaped = false;
        let mut extra = vec![];
        for c in self.text.chars() {
            if c == '|' && !escaped {
                while spans.peek().is_some_and(|s| s.end <= pos) {
                    spans.next();
                }
                if spans.peek().is_some_and(|s| {
                    s.start <= pos
                        && s.syntax.as_deref() != Some("escape")
                        && (s.attrs["code"] == true
                            || s.attrs["math"] == true
                            || s.attrs["link"].is_string())
                }) {
                    extra.push((pos, "\\".to_owned()));
                }
            }
            escaped = c == '\\' && !escaped;
            pos += c.len_utf16();
        }
        if !extra.is_empty() {
            self.delimiters.extend(extra);
            self.delimiters.sort_by_key(|t| t.0);
        }
    }
    pub fn markdown_source(&self) -> Option<String> {
        self.render_source(|_, ch, out| out.push(ch))
    }
    pub(super) fn render_source(
        &self,
        mut emit: impl FnMut(usize, char, &mut String),
    ) -> Option<String> {
        if matches!(self.kind.as_str(), "inkBlock" | "imageBlock") {
            return None;
        }
        let mut out = String::new();
        let mut chars = self.text.chars();
        let mut pos = 0;
        for (at, delimiter) in &self.delimiters {
            while pos < *at {
                let ch = chars.next()?;
                emit(pos, ch, &mut out);
                pos += ch.len_utf16();
            }
            out.push_str(delimiter);
        }
        for ch in chars {
            emit(pos, ch, &mut out);
            pos += ch.len_utf16();
        }
        Some(out)
    }
}

pub(super) fn byte_offset(text: &str, offset: usize) -> Result<usize> {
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
        let mut projected = project(&unit, false)?;
        // Inserting a neighbouring paragraph must not replace a code/math block's
        // text container. Use the same empty gap as at an exposed image/ink edge.
        let mut to = to;
        let mut text = text;
        let mut boundary = false;
        if from.block == to.block
            && from.offset == to.offset
            && let Some(p) = projected.get(from.block)
        {
            let atomic = matches!(p.block.kind.as_str(), "imageBlock" | "inkBlock");
            let structured = matches!(p.block.kind.as_str(), "codeBlock" | "mathBlock");
            let gap = if from.offset == 0 && (structured || atomic) {
                text.strip_suffix('\n')
                    .map(|body| (from.block, p.marker, body))
            } else if (atomic && from.offset == 1)
                || (structured
                    && text.starts_with('\n')
                    && from.offset == p.block.markdown_source().unwrap().encode_utf16().count())
            {
                text.strip_prefix('\n')
                    .map(|body| (from.block + 1, p.end, body))
            } else {
                None
            };
            if let Some((block, pos, body)) = gap {
                text = body;
                from = SourcePoint { block, offset: 0 };
                to = SourcePoint { block, offset: 0 };
                projected.insert(block, Projected::new(None, pos));
                boundary = true;
            }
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
            let matched = align(old, &lines);
            let mut updates = vec![];
            let mut created = vec![];
            let mut paragraphs = vec![];
            // Put new markers before the surviving suffix. Splitting a paragraph leaves
            // the suffix's original Loro characters on the right side of the marker.
            let mut suffix_start = old[old.len() - 1].end;
            let mut pos = suffix_start;
            for (i, line) in lines.iter().enumerate().rev() {
                let retain = matched[i];
                if let Some(j) = retain {
                    pos = old[j].marker;
                }
                if let Line::Text(raw) = line {
                    let (kind, plain, checked, depth) = prefix(raw);
                    let parsed = parse(plain);
                    if retain.is_none() {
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
                            suffix_start = pos;
                        }
                        created.push(marker(&flow, &blocks, pos, kind, checked, depth)?);
                    }
                    paragraphs.push((i, kind, checked, depth, parsed));
                } else if let Some(j) = retain {
                    updates.push((line, &old[j].block));
                } else {
                    created.push(line.insert(&flow, &blocks, pos)?);
                }
            }
            if !created.is_empty() {
                doc.set_next_commit_origin("init");
                doc.commit();
                for mask in &created {
                    mask.delete("init")?;
                }
            }
            // Only visibility and edits to existing containers belong to the undo step.
            for (line, block) in updates {
                line.update(&blocks, block)?;
            }
            // Hiding a paragraph joins its text to a preceding retained paragraph.
            // Else remove the orphaned characters, except for the split-off suffix.
            let hide = |gap: &[Projected], shift: usize, join: bool| -> Result<()> {
                for p in gap.iter().rev() {
                    if let Some(key) = p.block.id {
                        schema::child_map(&record(&blocks, key)?, "hiddenBy")?
                            .insert(&Uuid::now_v7().to_string(), true)?;
                    }
                    if !join {
                        for r in p.ranges.iter().rev() {
                            let end = r.end.min(suffix_start);
                            if r.start < end {
                                flow.delete(r.start + shift, end - r.start)?;
                            }
                        }
                    }
                }
                Ok(())
            };
            // Each new marker to the left shifts the old flow coordinates by one.
            let mut shift = created.len();
            let mut end = old.len();
            for (i, &index) in matched.iter().enumerate().rev() {
                if let Some(j) = index {
                    hide(&old[j + 1..end], shift, matches!(lines[i], Line::Text(_)))?;
                    end = j;
                } else {
                    shift -= 1;
                }
            }
            hide(&old[..end], 0, false)?;
            let changed_structure = old.len() != 1 || lines.len() != 1 || matched[0].is_none();
            let revised = if changed_structure && !paragraphs.is_empty() {
                Some(project(&unit, false)?)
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
                // Inserted text can inherit marks through a new paragraph marker.
                if (changed_structure && !part.is_empty())
                    || !p.block.spans.is_empty()
                    || !parsed.marks.is_empty()
                {
                    formatted.push((i, parsed));
                }
            }
            if !formatted.is_empty() {
                let next = project(&unit, false)?;
                for (i, parsed) in formatted {
                    let p = &next[from.block + i];
                    parsed.reconcile(&flow, p)?;
                }
            }
            Ok(())
        })?;
        let mut blocks = project(&unit, true)?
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
            source_hash,
        })
    }
}
