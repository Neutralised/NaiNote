//! Derived styles only. Never write these ranges back to Loro or normalize source lines.
use super::{Block, Projected};
use serde_json::{Value, json};

fn plain(b: &Block) -> bool {
    b.kind == "textBlock" && b.style["type"] == "paragraph" && b.style["quoteDepth"] == 0
}

// Both the editor and PDF worker slice JavaScript strings at UTF-16 offsets.
fn cells(b: &Block) -> Option<Vec<[usize; 2]>> {
    if !plain(b) || !b.text.contains('|') {
        return None;
    }
    let mut spans = b.spans.iter().peekable();
    let mut result = Vec::new();
    let (mut pos, mut start, mut end) = (0, None, 0);
    let mut pipe = false;
    for c in b.text.chars() {
        if c == '|' {
            while spans.peek().is_some_and(|s| s.end <= pos) {
                spans.next();
            }
            let protected = spans.peek().is_some_and(|s| {
                s.start <= pos
                    && (s.syntax.as_deref() == Some("escape")
                        || s.attrs["code"] == true
                        || s.attrs["math"] == true
                        || s.attrs["link"].is_string())
            });
            if !protected {
                if pipe || start.is_some() {
                    result.push(start.map_or([pos, pos], |a| [a, end]));
                }
                pipe = true;
                start = None;
                pos += 1;
                continue;
            }
        }
        if !c.is_whitespace() {
            start.get_or_insert(pos);
            end = pos + c.len_utf16();
        }
        pos += c.len_utf16();
    }
    if let Some(a) = start {
        result.push([a, end]);
    }
    (pipe && !result.is_empty()).then_some(result)
}
fn delimiter(b: &Block) -> Option<Vec<&'static str>> {
    if !plain(b) || !b.spans.is_empty() || !b.text.contains('|') || !b.text.is_ascii() {
        return None;
    }
    cells(b)?
        .iter()
        .map(|&[a, z]| {
            let s = &b.text[a..z];
            let d = s.strip_prefix(':').unwrap_or(s);
            let d = d.strip_suffix(':').unwrap_or(d);
            if d.is_empty() || !d.bytes().all(|v| v == b'-') {
                return None;
            }
            Some(match (s.starts_with(':'), s.ends_with(':')) {
                (true, true) => "center",
                (false, true) => "right",
                _ => "left",
            })
        })
        .collect()
}
pub(super) fn derive(rows: &mut [Projected]) {
    let mut i = 1;
    while i < rows.len() {
        if let Some(align) = delimiter(&rows[i].block)
            && let Some(header) = cells(&rows[i - 1].block)
            && header.len() == align.len()
        {
            rows[i - 1].block.style = json!({"type":"tableHead","cells":header,"align":align});
            rows[i].block.style = json!({"type":"tableDelimiter"});
            i += 1;
            while i < rows.len() {
                let Some(row) = cells(&rows[i].block) else {
                    break;
                };
                // Don't silently hide surplus fields in a malformed row.
                if row.len() > header.len() {
                    break;
                }
                rows[i].block.style = json!({"type":"tableRow","cells":row});
                i += 1;
            }
        } else {
            i += 1;
        }
    }
    let mut refs = std::collections::HashMap::new();
    for row in rows.iter() {
        let b = &row.block;
        if !plain(b)
            || !b.text.starts_with('[')
            || !b.text.contains("]:")
            || b.spans.first().is_some_and(|s| s.start == 0)
        {
            continue;
        }
        if let Some(name) = footnote_label(&b.text) {
            refs.entry(format!("^{name}").to_lowercase()).or_default();
        } else {
            let parser = pulldown_cmark::Parser::new(&b.text);
            for (key, def) in parser.reference_definitions().iter() {
                refs.entry(key.to_lowercase())
                    .or_insert_with(|| def.dest.to_string());
            }
        }
    }
    for row in rows {
        extensions(&mut row.block, &refs);
    }
}

pub(super) fn alert_title(text: &str) -> bool {
    matches!(
        text,
        "[!NOTE]" | "[!TIP]" | "[!IMPORTANT]" | "[!CAUTION]" | "[!WARNING]"
    )
}

pub(super) fn footnote_label(text: &str) -> Option<&str> {
    let (label, _) = text.strip_prefix("[^")?.split_once("]:")?;
    (!label.is_empty() && !label.contains(['[', ']']) && !label.contains(char::is_whitespace))
        .then_some(label)
}

// Parse presentation-only markup on the remaining literal text. Mask existing
// rich-text runs so punctuation inside code, math or escapes stays literal.
fn extensions(b: &mut Block, refs: &std::collections::HashMap<String, String>) {
    use pulldown_cmark::{Event, LinkType, Options, Parser, Tag};
    if b.kind != "textBlock" || (!b.text.contains(['[', '<', '^', '~']) && !b.text.contains("://"))
    {
        return;
    }
    let mut masked = String::with_capacity(b.text.len());
    let mut spans = b.spans.iter().peekable();
    let mut offsets = vec![0; b.text.len() + 1];
    let mut pos = 0;
    for (i, c) in b.text.char_indices() {
        offsets[i] = pos;
        while spans.peek().is_some_and(|s| s.end <= pos) {
            spans.next();
        }
        if spans.peek().is_some_and(|s| {
            s.start <= pos
                && (s.syntax.as_deref() == Some("escape")
                    || s.attrs["code"] == true
                    || s.attrs["math"] == true
                    || s.attrs["link"].is_string())
        }) {
            for _ in 0..c.len_utf8() {
                masked.push('x')
            }
        } else {
            masked.push(c)
        }
        pos += c.len_utf16();
    }
    offsets[b.text.len()] = pos;
    let mut marks = vec![];
    let mut add = |a: usize, z: usize, key: &str, value: Value| {
        if a < z {
            marks.push(json!([offsets[a], offsets[z], key, value]));
        }
    };
    if b.style["quoteDepth"].as_u64().unwrap_or_default() > 0 && alert_title(&masked) {
        add(0, 2, "hidden", true.into());
        add(2, masked.len() - 1, "bold", true.into());
        add(masked.len() - 1, masked.len(), "hidden", true.into());
    }
    if let Some(label) = footnote_label(&masked)
        && refs.contains_key(&format!("^{label}").to_lowercase())
    {
        add(0, 2, "hidden", true.into());
        add(2, label.len() + 2, "sup", true.into());
        let end = label.len() + 4;
        add(end - 2, end, "hidden", true.into());
        // A definition is not also a shortcut reference. Keep the body offsets intact.
        masked.replace_range(..end, &"x".repeat(end));
    }
    let mut underline = None;
    // Bound expansion of a long destination repeated via many short labels.
    let mut budget = b.text.len().saturating_mul(32).max(4096);
    let resolve = |link: pulldown_cmark::BrokenLink<'_>| {
        let target = refs.get(&link.reference.to_lowercase())?;
        budget = budget.checked_sub(target.len())?;
        Some((
            pulldown_cmark::CowStr::from(target.clone()),
            pulldown_cmark::CowStr::from(""),
        ))
    };
    let mut in_link = false;
    for (e, r) in Parser::new_with_broken_link_callback(&masked, Options::empty(), Some(resolve))
        .into_offset_iter()
    {
        let (a, z) = (r.start, r.end);
        match e {
            // Typora permits word-internal H~2~O and x^2^, unlike CommonMark's
            // delimiter flanking rules. Only scan literal text, never link targets.
            Event::Text(_) => {
                if !in_link && masked[a..z].contains("://") {
                    let mut cursor = a;
                    for part in masked[a..z].split_inclusive(|c: char| {
                        c.is_whitespace() || "|<>，。；！？（）".contains(c)
                    }) {
                        let at = cursor;
                        cursor += part.len();
                        let url = part.trim_end_matches(|c: char| {
                            c.is_whitespace() || "|<>，。；！？（）.,;!?".contains(c)
                        });
                        if super::schema::is_valid_link_target(url)
                            && url
                                .split_once("://")
                                .is_some_and(|(_, host)| !host.is_empty() && !host.starts_with('/'))
                            && b.text[at..cursor] == *part
                        {
                            add(at, at + url.len(), "link", url.to_owned().into());
                        }
                    }
                }
                let mut open = None;
                for (j, c) in masked[a..z].char_indices() {
                    let at = a + j;
                    if c.is_whitespace() {
                        open = None;
                        continue;
                    }
                    if !matches!(c, '~' | '^') {
                        continue;
                    }
                    if let Some((from, marker)) = open
                        && marker == c
                    {
                        if at > from + 1 {
                            add(from, from + 1, "hidden", true.into());
                            add(
                                from + 1,
                                at,
                                if c == '^' { "sup" } else { "sub" },
                                true.into(),
                            );
                            add(at, at + 1, "hidden", true.into());
                        }
                        open = None;
                    } else {
                        open = Some((at, c));
                    }
                }
            }
            Event::InlineHtml(t)
                if matches!(t.to_ascii_lowercase().as_str(), "<br>" | "<br/>" | "<br />") =>
            {
                add(a, z, "lineBreak", true.into())
            }
            Event::InlineHtml(t) if t.eq_ignore_ascii_case("<u>") => underline = Some(a),
            Event::InlineHtml(t) if t.eq_ignore_ascii_case("</u>") => {
                if let Some(from) = underline.take() {
                    add(from, from + 3, "hidden", true.into());
                    add(from + 3, a, "underline", true.into());
                    add(a, z, "hidden", true.into());
                }
            }
            Event::End(pulldown_cmark::TagEnd::Link) => in_link = false,
            Event::Start(Tag::Link {
                link_type,
                dest_url,
                ..
            }) => {
                in_link = true;
                let (start, end) = match link_type {
                    LinkType::Inline => {
                        let Some((label, _)) = masked[r].split_once("](") else {
                            continue;
                        };
                        (a + 1, a + label.len())
                    }
                    LinkType::ShortcutUnknown
                        if dest_url.is_empty() && masked[a..z].starts_with("[^") =>
                    {
                        add(a, a + 2, "hidden", true.into());
                        add(a + 2, z - 1, "sup", true.into());
                        add(z - 1, z, "hidden", true.into());
                        continue;
                    }
                    LinkType::ReferenceUnknown | LinkType::CollapsedUnknown => {
                        let Some((label, _)) = masked[a..z].rsplit_once("][") else {
                            continue;
                        };
                        (a + 1, a + label.len())
                    }
                    LinkType::ShortcutUnknown => (a + 1, z - 1),
                    LinkType::Autolink | LinkType::Email => (a + 1, z - 1),
                    _ => continue,
                };
                if start >= end || masked[end..z] != b.text[end..z] {
                    continue;
                }
                let dest_url = if link_type == LinkType::Email {
                    format!("mailto:{dest_url}")
                } else {
                    dest_url.into_string()
                };
                let key = if super::schema::is_valid_link_target(&dest_url) {
                    "link"
                } else if !dest_url.contains([':', '\\'])
                    && !dest_url.starts_with('/')
                    && !dest_url.is_empty()
                {
                    "relative"
                } else {
                    continue;
                };
                add(a, start, "hidden", true.into());
                add(start, end, key, dest_url.into());
                add(end, z, "hidden", true.into());
            }
            _ => {}
        }
    }
    if !marks.is_empty() {
        b.style["marks"] = Value::Array(marks);
    }
}
