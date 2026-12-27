//! Shared, ordered Markdown projection and editing intents. Blocks stay in one LoroText.
//! `after` is derived from the visible page order; it is never stored on the section.
use crate::{Error, NoteDoc, NoteReplica, Result, Uuid, WireVersion, schema};
use loro::{Container, LoroMap, LoroText, LoroValue, ToJson, ValueOrContainer, loro_value};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use unicode_properties::UnicodeEmoji;
use unicode_segmentation::UnicodeSegmentation;

#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct Section {
    pub standalone: bool,
    pub id: Uuid,
    pub after: Option<Uuid>,
    pub deleted: bool,
    pub blocks: Vec<Block>,
    pub removed: Vec<Removed>,
    #[serde(rename = "sourceHash")]
    pub source_hash: crate::AssetHash,
    pub layout: Option<crate::layout::Layout>,
}
#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct Removed {
    pub id: Uuid,
    pub kind: String,
}
#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct Block {
    /// Implicit paragraphs have no permanent ID until styled.
    pub id: Option<Uuid>,
    pub kind: String,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub emoji: bool,
    pub text: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub syntax: Option<String>,
    pub style: Value,
    pub checked: bool,
    pub spans: Vec<Span>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub delimiters: Vec<(usize, String)>,
    /// Next item marker for immediate editing, never persisted or typeset.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub continuation: Option<String>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub ink: Vec<Trace>,
}
#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct Trace {
    pub id: Uuid,
    pub color: u32,
    pub paths: Vec<Vec<[f64; 3]>>,
}
#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct Span {
    pub start: usize,
    pub end: usize,
    pub attrs: Value,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub syntax: Option<String>,
}

#[derive(Debug, Deserialize)]
#[serde(tag = "op", rename_all = "camelCase")]
pub enum Edit {
    Replace {
        id: Uuid,
        from: SourcePoint,
        to: SourcePoint,
        text: String,
    },
    Publish {
        id: Uuid,
        hash: crate::AssetHash,
        #[serde(rename = "sourceHash")]
        source_hash: crate::AssetHash,
        count: u32,
    },
    Embed {
        id: Uuid,
        block: usize,
        offset: usize,
        content: EmbedContent,
    },
    MoveBlock {
        id: Uuid,
        block: usize,
        /// Gap before a visible block, or the end of the chapter.
        before: usize,
    },
    RemoveBlock {
        id: Uuid,
        block: usize,
    },
    RestoreBlock {
        id: Uuid,
        target: Uuid,
    },
    Resize {
        id: Uuid,
        block: usize,
        size: f64,
    },
    Draw {
        id: Uuid,
        block: usize,
        samples: Vec<[f32; 3]>,
        color: u32,
        width: f32,
    },
    Insert {
        after: Option<Uuid>,
        text: String,
    },
    Delete {
        id: Uuid,
    },
    Restore {
        id: Uuid,
    },
    Write {
        id: Uuid,
        block: usize,
        text: String,
    },
    Style {
        id: Uuid,
        block: usize,
        style: String,
    },
    Check {
        id: Uuid,
        block: usize,
        checked: bool,
    },
    Mark {
        id: Uuid,
        block: usize,
        start: usize,
        end: usize,
        mark: String,
        #[serde(default)]
        value: Option<String>,
    },
    Join {
        id: Uuid,
        block: usize,
    },
}

#[derive(Debug, Deserialize)]
#[serde(tag = "kind", rename_all = "camelCase")]
pub enum EmbedContent {
    CodeBlock { language: String, text: String },
    MathBlock { text: String },
    ImageBlock { source: ImageSource, text: String },
    InkBlock,
}
#[derive(Debug, Deserialize, Serialize)]
pub struct ImageSource {
    pub hash: String,
    pub width: u32,
    pub height: u32,
}
impl ImageSource {
    pub fn inspect(bytes: &[u8]) -> Result<Self> {
        let (_, width, height) = crate::inspect_image(bytes)?;
        Ok(Self {
            hash: crate::AssetHash::digest(bytes).to_hex(),
            width,
            height,
        })
    }
}
fn insert_embed(
    doc: &loro::LoroDoc,
    flow: &LoroText,
    blocks: &LoroMap,
    pos: usize,
    content: EmbedContent,
) -> Result<()> {
    let (hidden, _) = embed_marker(flow, blocks, pos, content)?;
    let right = marker(flow, blocks, pos + 1, "paragraph", false, 0)?;
    schema::reveal(doc, hidden)?;
    right.delete("init")?;
    Ok(())
}
fn embed_marker(
    flow: &LoroText,
    blocks: &LoroMap,
    pos: usize,
    content: EmbedContent,
) -> Result<(LoroMap, LoroMap)> {
    let id = Uuid::now_v7().to_string();
    let m = blocks.insert_container(&id, LoroMap::new())?;
    let hidden = m.insert_container("hiddenBy", LoroMap::new())?;
    hidden.insert("init", true)?;
    let field = |key: &str, text: String| -> Result<()> {
        let value = m.insert_container(key, LoroText::new())?;
        if !text.is_empty() {
            value.insert(0, &text)?;
        }
        Ok(())
    };
    match content {
        EmbedContent::CodeBlock { language, text } => {
            m.insert("kind", "codeBlock")?;
            m.insert("language", language)?;
            field("code", text)?;
        }
        EmbedContent::MathBlock { text } => {
            m.insert("kind", "mathBlock")?;
            field("latex", text)?;
        }
        EmbedContent::ImageBlock { source, text } => {
            m.insert("kind", "imageBlock")?;
            let value =
                loro_value!({"hash":source.hash,"width":source.width,"height":source.height});
            m.insert("source", value)?;
            m.insert("widthRatio", 1.0)?;
            field("alt", text)?;
        }
        EmbedContent::InkBlock => {
            m.insert("kind", "inkBlock")?;
            m.insert("height", 0.5)?;
            m.insert("template", schema::blank_paper())?;
            m.insert_container("ink", loro::LoroMovableList::new())?;
        }
    }
    flow.insert(pos, "\u{fffc}")?;
    flow.mark(pos..pos + 1, "blockId", id)?;
    Ok((hidden, m))
}
fn paragraph() -> LoroValue {
    loro_value!({"type":"paragraph","quoteDepth":0})
}
fn style(name: &str, depth: i64) -> Result<LoroValue> {
    Ok(match name {
        "paragraph" => paragraph(),
        "quote" => loro_value!({"type":"paragraph","quoteDepth":1}),
        "bullet" | "ordered" | "task" => {
            loro_value!({"type":"listItem","listKind":name,"depth":depth,"start":1})
        }
        "h1" | "h2" | "h3" | "h4" | "h5" | "h6" => {
            loro_value!({"type":"heading","level":(name.as_bytes()[1]-b'0') as i64})
        }
        token if token.ends_with('.') => {
            let start = token[..token.len() - 1]
                .parse::<i64>()
                .map_err(|_| Error::Invalid("ordered start"))?;
            if start < 0 {
                return Err(Error::Invalid("ordered start"));
            }
            loro_value!({"type":"listItem","listKind":"ordered","depth":depth,"start":start})
        }
        _ => return Err(Error::Invalid("paragraph style")),
    })
}
// Canonical list indentation is two spaces per level. Keep excessive or
// ambiguous indentation as literal text instead of allocating an unbounded prefix.
const MAX_DEPTH: usize = 64;
fn prefix(line: &str) -> (&str, &str, bool, i64) {
    let body = line.trim_start_matches([' ', '\t']);
    let (kind, text, checked) = unindented(body);
    if body.len() == line.len() {
        return (kind, text, checked, 0);
    }
    if matches!(kind, "bullet" | "ordered" | "task") || kind.ends_with('.') {
        let spaces: usize = line[..line.len() - body.len()]
            .bytes()
            .map(|c| if c == b'\t' { 2 } else { 1 })
            .sum();
        if spaces <= MAX_DEPTH * 2 && spaces.is_multiple_of(2) {
            return (kind, text, checked, (spaces / 2) as i64);
        }
    }
    ("paragraph", line, false, 0)
}
fn unindented(line: &str) -> (&str, &str, bool) {
    if line.starts_with(['-', '*'])
        && line
            .bytes()
            .all(|b| b == line.as_bytes()[0] || b.is_ascii_whitespace())
        && line.bytes().filter(|c| *c == line.as_bytes()[0]).count() >= 3
    {
        return ("paragraph", line, false);
    }
    for (token, kind) in [
        ("###### ", "h6"),
        ("##### ", "h5"),
        ("#### ", "h4"),
        ("### ", "h3"),
        ("## ", "h2"),
        ("# ", "h1"),
        ("> ", "quote"),
        ("- [x] ", "task"),
        ("- [ ] ", "task"),
        ("- ", "bullet"),
        ("* ", "bullet"),
        ("1. ", "ordered"),
    ] {
        if let Some(body) = line.strip_prefix(token) {
            return (kind, body, token == "- [x] ");
        }
    }
    if let Some((digits, body)) = line.split_once(". ")
        && digits.bytes().all(|b| b.is_ascii_digit())
        && digits.parse::<i64>().is_ok()
    {
        return (&line[..digits.len() + 1], body, false);
    }
    ("paragraph", line, false)
}
fn record(blocks: &LoroMap, id: Uuid) -> Result<LoroMap> {
    match blocks.get(&id.to_string()) {
        Some(ValueOrContainer::Container(Container::Map(m))) => Ok(m),
        _ => Err(Error::Invalid("block record")),
    }
}
mod presentation;
pub(crate) mod source;
#[derive(Clone, Copy, Debug, Deserialize)]
pub struct SourcePoint {
    pub block: usize,
    pub offset: usize,
}
fn marker(
    flow: &LoroText,
    blocks: &LoroMap,
    pos: usize,
    kind: &str,
    checked: bool,
    depth: i64,
) -> Result<LoroMap> {
    let id = Uuid::now_v7().to_string();
    let block = blocks.insert_container(&id, LoroMap::new())?;
    block.insert("kind", "textBlock")?;
    block.insert("style", style(kind, depth)?)?;
    if checked {
        block.insert("checked", true)?;
    }
    let hidden = block.insert_container("hiddenBy", LoroMap::new())?;
    hidden.insert("init", true)?;
    flow.insert(pos, "\u{fffc}")?;
    flow.mark(pos..pos + 1, "blockId", id)?;
    Ok(hidden)
}

// Raw positions are Unicode scalar indices. Only visible text contributes to a selection.
struct Projected {
    block: Block,
    marker: usize,
    ranges: Vec<std::ops::Range<usize>>,
    end: usize,
    utf16: usize,
}
impl Projected {
    fn new(id: Option<Uuid>, pos: usize) -> Self {
        Self {
            block: Block {
                id,
                kind: "textBlock".into(),
                emoji: false,
                text: String::new(),
                syntax: None,
                style: json!({"type":"paragraph","quoteDepth":0}),
                checked: false,
                delimiters: vec![],
                continuation: None,
                spans: vec![],
                ink: vec![],
            },
            marker: pos,
            ranges: vec![],
            end: pos + usize::from(id.is_some()),
            utf16: 0,
        }
    }
    fn raw(&self, mut offset: usize) -> usize {
        for range in &self.ranges {
            if offset < range.len() {
                return range.start + offset;
            }
            offset -= range.len();
        }
        self.end
    }
    fn selected(&self, from: usize, to: usize) -> Vec<std::ops::Range<usize>> {
        let mut at = 0;
        let mut out = vec![];
        for r in &self.ranges {
            let a = from.saturating_sub(at);
            let b = to.saturating_sub(at).min(r.len());
            if a < b {
                out.push(r.start + a..r.start + b)
            }
            at += r.len();
        }
        out
    }
}
fn project(unit: &LoroMap, mut removed: Option<&mut Vec<Removed>>) -> Result<Vec<Projected>> {
    let flow = schema::child_text(unit, "flow")?;
    let blocks = schema::child_map(unit, "blocks")?;
    let mut positions = std::collections::HashMap::new();
    let mut relocated = std::collections::HashSet::new();
    let rich = flow.get_richtext_value();
    let deltas = rich.as_list().ok_or(Error::Invalid("flow"))?;
    if deltas.iter().any(|d| {
        d.as_map()
            .and_then(|m| m.get("attributes"))
            .and_then(|a| a.as_map())
            .is_some_and(|a| a.contains_key("moveId"))
    }) {
        for key in blocks.keys() {
            let id = crate::parse_id(&key)?;
            if let Some(ValueOrContainer::Value(value)) = record(&blocks, id)?.get("position") {
                positions.insert(schema::string(&value)?.to_owned(), id);
                relocated.insert(id);
            }
        }
    }
    let mut output: Vec<Projected> = vec![];
    let mut pos = 0;
    for delta in deltas.iter() {
        let insert = schema::string(&delta["insert"])?;
        let attrs = delta
            .as_map()
            .and_then(|d| d.get("attributes"))
            .and_then(|a| a.as_map());
        let attr = |key: &str| attrs.and_then(|a| a.get(key)).filter(|v| !v.is_null());
        let original = attr("blockId");
        let moved = attr("moveId");
        if original.is_some() || moved.is_some() {
            let active = if let Some(value) = original {
                let id = crate::parse_id(schema::string(value)?)?;
                (!relocated.contains(&id)).then_some(id)
            } else {
                positions.get(schema::string(moved.unwrap())?).copied()
            };
            let Some(id) = active else {
                pos += 1;
                if let Some(last) = output.last_mut() {
                    last.end = pos;
                }
                continue;
            };
            let m = record(&blocks, id)?;
            if schema::child_map(&m, "hiddenBy")?.is_empty() {
                let mut item = Projected::new(Some(id), pos);
                let fields = m.get_value();
                let b = &mut item.block;
                b.kind = schema::string(&fields["kind"])?.to_owned();
                if b.kind == "textBlock" {
                    b.style = fields["style"].to_json_value();
                    b.checked = fields.as_map().and_then(|a| a.get("checked"))
                        == Some(&LoroValue::Bool(true));
                } else {
                    match b.kind.as_str() {
                        "codeBlock" => {
                            b.syntax = fields
                                .as_map()
                                .and_then(|m| m.get("fence"))
                                .map(schema::string)
                                .transpose()?
                                .map(str::to_owned);
                            b.text = schema::child_text(&m, "code")?.to_string();
                            b.style = json!({"language":schema::string(&fields["language"])?});
                        }
                        "mathBlock" => {
                            b.text = schema::child_text(&m, "latex")?.to_string();
                            b.syntax = fields
                                .as_map()
                                .and_then(|m| m.get("delimiter"))
                                .map(schema::string)
                                .transpose()?
                                .map(str::to_owned);
                        }
                        "imageBlock" => {
                            b.text = schema::child_text(&m, "alt")?.to_string();
                            b.style = json!({"source":fields["source"].to_json_value(),"widthRatio":fields["widthRatio"].to_json_value()});
                        }
                        "inkBlock" => {
                            if removed.is_some() {
                                b.ink = schema::block_strokes(&m)?
                                    .into_iter()
                                    .map(|s| Trace {
                                        id: s.object_id,
                                        color: s.pen.color,
                                        paths: s.visible_paths().collect(),
                                    })
                                    .filter(|t| !t.paths.is_empty())
                                    .collect();
                            }
                            b.style = json!({"height":fields["height"].to_json_value(),"template":fields["template"].to_json_value()})
                        }
                        _ => return Err(Error::Invalid("block kind")),
                    }
                }
                output.push(item);
            } else {
                if let Some(last) = output.last_mut() {
                    last.end = pos + 1;
                }
                if let Some(deleted) = removed.as_deref_mut()
                    && schema::child_map(&m, "hiddenBy")?.get("init").is_none()
                {
                    let kind = schema::string(&m.get_value()["kind"])?.to_owned();
                    if kind != "textBlock" {
                        deleted.push(Removed { id, kind });
                    }
                }
            }
            pos += 1;
            continue;
        }
        if output.last().is_none_or(|b| b.block.kind != "textBlock") {
            output.push(Projected::new(None, pos));
        }
        let p = output.last_mut().unwrap();
        let end = pos + insert.chars().count();
        p.ranges.push(pos..end);
        p.end = end;
        pos = end;
        let start = p.utf16;
        p.utf16 += insert.encode_utf16().count();
        p.block.text.push_str(insert);
        if let Some(a) = attrs.filter(|a| !a.is_empty()) {
            let mut attrs = Value::Object(
                a.iter()
                    .filter(|(_, v)| !v.is_null() && **v != LoroValue::Bool(false))
                    .map(|(k, v)| (k.to_string(), v.to_json_value()))
                    .collect(),
            );
            let syntax = attrs
                .as_object_mut()
                .unwrap()
                .remove("mdSyntax")
                .and_then(|v| v.as_str().map(str::to_owned));
            if syntax.is_none() && attrs.as_object().unwrap().is_empty() {
                continue;
            }
            p.block.spans.push(Span {
                syntax,
                start,
                end: p.utf16,
                attrs,
            });
        }
    }
    if output.is_empty() {
        output.push(Projected::new(None, pos));
    }
    for p in &mut output {
        p.block.emoji = p
            .block
            .text
            .chars()
            .any(|c| c == '\u{20e3}' || (!c.is_ascii() && c.is_emoji_char()));
        p.block.delimiters = p.block.delimiters();
        p.block.continuation = p.block.list_marker(true);
    }
    // Derive presentation after source delimiters. A rule remains editable source text.
    for i in 0..output.len() {
        let (before, rest) = output.split_at_mut(i);
        let b = &mut rest[0].block;
        if b.kind != "textBlock"
            || b.style["type"] != "paragraph"
            || b.style["quoteDepth"] != 0
            || !b.spans.is_empty()
        {
            continue;
        }
        let line = b.text.trim_matches([' ', '\t']);
        let Some(marker @ (b'-' | b'*' | b'_' | b'=')) = line.bytes().next() else {
            continue;
        };
        if !line.bytes().all(|c| c == marker || c == b' ' || c == b'\t') {
            continue;
        }
        if matches!(marker, b'-' | b'=')
            && line.bytes().all(|c| c == marker)
            && let Some(prev) = before.last_mut().map(|p| &mut p.block)
            && prev.kind == "textBlock"
            && prev.style["type"] == "paragraph"
            && prev.style["quoteDepth"] == 0
            && !prev.text.trim().is_empty()
        {
            prev.style = json!({"type":"heading","level":if marker==b'=' {1} else {2}});
            b.style = json!({"type":"setext"});
        } else if marker != b'=' && line.bytes().filter(|c| *c == marker).count() >= 3 {
            b.style = json!({"type":"rule"});
        }
    }
    presentation::derive(&mut output);
    Ok(output)
}
// Hash the typesetter's inputs, not editor identities or display-only previews.
// Stream the JSON into SHA-256 so embedded ink needs no second chapter-sized buffer.
fn fingerprint(blocks: &[Block]) -> Result<crate::AssetHash> {
    use sha2::{Digest, Sha256};
    let mut hash = Sha256::new();
    // Existing ink stays on the published PDF until the user confirms a reflow.
    if blocks.iter().any(|block| block.kind == "codeBlock") {
        hash.update(b"code-layout:1\n");
        if blocks.iter().any(|b| {
            b.kind == "codeBlock"
                && matches!(
                    b.style["language"]
                        .as_str()
                        .unwrap_or_default()
                        .trim()
                        .to_ascii_lowercase()
                        .as_str(),
                    "kt" | "kotlin" | "kts"
                )
        }) {
            hash.update(b"kotlin:1\n");
        }
    }
    if blocks.iter().any(|b| {
        b.spans.iter().any(|s| {
            s.attrs["link"]
                .as_str()
                .is_some_and(|url| !url.starts_with('#'))
        })
    }) {
        hash.update(b"link-layout:1\n");
    }
    if blocks.iter().any(|b| b.emoji) {
        hash.update(b"emoji-layout:1\n");
    }
    for block in blocks {
        let spans = block
            .spans
            .iter()
            .filter(|s| s.attrs.as_object().is_some_and(|a| !a.is_empty()))
            .map(|s| (s.start, s.end, &s.attrs))
            .collect::<Vec<_>>();
        let ink = block
            .ink
            .iter()
            .map(|t| (t.color, &t.paths))
            .collect::<Vec<_>>();
        let checked = block.style["listKind"] == "task" && block.checked;
        serde_json::to_writer(
            &mut hash,
            &(&block.kind, &block.text, &block.style, checked, spans, ink),
        )
        .map_err(|_| Error::Invalid("chapter content"))?;
    }
    Ok(crate::AssetHash::from_bytes(hash.finalize().into()))
}
impl NoteReplica {
    /// Ordered chapters for export and readers. Skip `deleted` entries for publication.
    pub fn markdown(&self) -> Result<Vec<Section>> {
        self.project_sections(None)
    }
    fn project_sections(&self, only: Option<Uuid>) -> Result<Vec<Section>> {
        let mut sections = vec![];
        let mut after = None;
        for unit in schema::maps(&self.raw_doc().get_movable_list("units")) {
            let unit = unit?;
            let masks = schema::child_map(&unit, "hiddenBy")?;
            if masks.get("init").is_some() {
                continue;
            }
            let deleted = !masks.is_empty();
            let id = schema::id(&unit, "unitId")?;
            if schema::string(&unit.get_value()["kind"])? == "markdownSection" {
                if only.is_some_and(|wanted| wanted != id) {
                    continue;
                }
                let mut removed = vec![];
                let blocks: Vec<_> = project(&unit, Some(&mut removed))?
                    .into_iter()
                    .map(|p| p.block)
                    .collect();
                sections.push(Section {
                    standalone: unit.get("role").is_some(),
                    source_hash: fingerprint(&blocks)?,
                    layout: crate::layout::publication(&unit)?,
                    id,
                    after,
                    deleted,
                    blocks,
                    removed,
                });
            } else if !deleted {
                after = Some(id)
            }
        }
        Ok(sections)
    }
}
fn boundary(text: &str, offset: usize) -> Result<usize> {
    let (mut u, mut chars) = (0, 0);
    for g in text.graphemes(true) {
        if u == offset {
            return Ok(chars);
        }
        u += g.encode_utf16().count();
        chars += g.chars().count();
    }
    if u == offset {
        Ok(chars)
    } else {
        Err(Error::Invalid("grapheme boundary"))
    }
}
fn diff<'a>(old: &str, new: &'a str) -> (usize, usize, &'a str) {
    let prefix = old
        .graphemes(true)
        .zip(new.graphemes(true))
        .take_while(|(a, b)| a == b)
        .map(|(x, _)| x.len())
        .sum::<usize>();
    let tail = old[prefix..]
        .graphemes(true)
        .rev()
        .zip(new[prefix..].graphemes(true).rev())
        .take_while(|(a, b)| a == b)
        .map(|(x, _)| x.len())
        .sum::<usize>();
    (
        old[..prefix].chars().count(),
        old[..old.len() - tail].chars().count(),
        &new[prefix..new.len() - tail],
    )
}

fn section(unit: &LoroMap) -> Result<LoroMap> {
    if schema::string(&unit.get_value()["kind"])? != "markdownSection" {
        return Err(Error::Invalid("expected a section"));
    }
    schema::child_map(unit, "hiddenBy")
}
fn anchor(doc: &loro::LoroDoc, after: Option<Uuid>) -> Result<usize> {
    let Some(id) = after else { return Ok(0) };
    for (i, item) in schema::maps(&doc.get_movable_list("units")).enumerate() {
        let item = item?;
        if schema::id(&item, "unitId")? == id && schema::child_map(&item, "hiddenBy")?.is_empty() {
            return Ok(i + 1);
        }
    }
    Err(Error::Invalid("section anchor"))
}
pub(crate) fn page_position(doc: &loro::LoroDoc, after: Option<Uuid>) -> Result<usize> {
    if after.is_none() {
        return Ok(doc.get_movable_list("units").len());
    }
    anchor(doc, after)
}
fn insertion(doc: &loro::LoroDoc, after: Option<Uuid>) -> Result<usize> {
    let start = anchor(doc, after)?;
    let units = doc.get_movable_list("units");
    for (i, unit) in schema::maps(&units).enumerate().skip(start) {
        let unit = unit?;
        if (schema::string(&unit.get_value()["kind"])? != "markdownSection"
            || unit.get("role").is_some())
            && schema::child_map(&unit, "hiddenBy")?.is_empty()
        {
            return Ok(i);
        }
    }
    Ok(units.len())
}
fn attribute(mark: &str, value: Option<String>) -> Result<Option<LoroValue>> {
    Ok(match mark {
        "bold" | "italic" | "strikethrough" | "code" | "math" => {
            value.map(|_| LoroValue::Bool(true))
        }
        "highlight" => value.map(|_| 0xffffdf80u32.into()),
        "link" => match value {
            Some(v) if schema::is_valid_link_target(&v) => Some(v.into()),
            None => None,
            _ => return Err(Error::Invalid("link")),
        },
        _ => return Err(Error::Invalid("inline mark")),
    })
}
// Initialise immutable marker/record pairs outside the undo stack. Only their visibility
// and ordinary text participate in the user's undo step, including multiline pastes.
fn write(
    doc: &loro::LoroDoc,
    flow: &LoroText,
    blocks: &LoroMap,
    p: &Projected,
    text: &str,
) -> Result<()> {
    let text = text.replace("\r\n", "\n").replace('\r', "\n");
    let (kind, body, checked, depth) = prefix(&text);
    let (start, end, insert) = diff(&p.block.text, body);
    let mut at = p.raw(start);
    let mut lines = insert.split('\n');
    let first = lines.next().unwrap();
    let mut hidden = Vec::new();
    let mut parts = vec![first];
    let implicit = p.block.id.is_none() && kind != "paragraph";
    if implicit {
        hidden.push(marker(flow, blocks, p.marker, kind, checked, depth)?);
        at += 1;
    }
    let mut continuation = if kind == "paragraph" {
        p.block.continuation.clone()
    } else {
        source::list_marker(&style(kind, depth)?.to_json_value(), false, true)
    };
    for (i, line) in lines.enumerate() {
        let (name, plain, check, indent) = prefix(line);
        let (name, check, indent) = if name == "paragraph"
            && let Some(token) = &continuation
        {
            let (kind, _, checked, depth) = prefix(token);
            (kind, checked, depth)
        } else {
            (name, check, indent)
        };
        hidden.push(marker(flow, blocks, at + i, name, check, indent)?);
        continuation = source::list_marker(&style(name, indent)?.to_json_value(), false, true);
        parts.push(plain);
    }
    let shift = hidden.len();
    if shift > 0 {
        doc.set_next_commit_origin("init");
        doc.commit();
        for mask in hidden {
            mask.delete("init")?;
        }
    }
    if let Some(id) = p.block.id
        && kind != "paragraph"
    {
        let m = record(blocks, id)?;
        m.insert("style", style(kind, depth)?)?;
        if kind == "task" {
            m.insert("checked", checked)?;
        }
    }
    for range in p.selected(start, end).into_iter().rev() {
        flow.delete(range.start + shift, range.len())?;
    }
    for (i, part) in parts.iter().enumerate().rev() {
        if !part.is_empty() {
            source::parse(part).insert(flow, at + i, i > 0)?;
        }
    }
    Ok(())
}
/// Applying the splice to the host's existing projection avoids sending unrelated
/// chapters, PDF pages or their ink through the language bridge on every edit.
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Patch {
    pub id: Uuid,
    pub start: usize,
    pub delete_count: usize,
    pub blocks: Vec<Block>,
    pub removed: Vec<Removed>,
    pub source_hash: crate::AssetHash,
}

impl NoteDoc {
    /// A Markdown note starts as a single editable section without a canvas or PDF asset.
    pub fn from_markdown(text: String) -> Result<Self> {
        if text.contains('\0') || text.contains('\u{fffc}') {
            return Err(Error::Invalid(
                "Markdown contains a binary or reserved character",
            ));
        }
        let mut doc = Self::new()?;
        doc.insert_section(None, &text, true)?;
        doc.clear_history();
        Ok(doc)
    }

    pub fn insert_markdown_page(&mut self, after: Option<Uuid>) -> Result<Section> {
        let id = self.insert_section(after, "", true)?;
        self.replica()
            .project_sections(Some(id))?
            .pop()
            .ok_or(Error::PageNotFound(id))
    }
    fn insert_section(
        &mut self,
        after: Option<Uuid>,
        text: &str,
        standalone: bool,
    ) -> Result<Uuid> {
        self.edit(false, |doc| {
            let pos = if standalone {
                page_position(doc, after)?
            } else {
                insertion(doc, after)?
            };
            let m = doc
                .get_movable_list("units")
                .insert_container(pos, LoroMap::new())?;
            m.insert("kind", "markdownSection")?;
            m.insert_container("layers", loro::LoroMovableList::new())?;
            let id = Uuid::now_v7();
            m.insert("unitId", id.to_string())?;
            if standalone {
                m.insert("role", "page")?;
            }
            let mask = m.insert_container("hiddenBy", LoroMap::new())?;
            mask.insert("init", true)?;
            let flow = m.insert_container("flow", LoroText::new())?;
            let blocks = m.insert_container("blocks", LoroMap::new())?;
            // Insert from the right so trailing styles never expand into the next paragraph.
            let normalized = text.replace("\r\n", "\n").replace('\r', "\n");
            for line in source::lines(&normalized).into_iter().rev() {
                line.insert(&flow, &blocks, 0)?.delete("init")?;
            }
            schema::reveal(doc, mask)?;
            Ok(id)
        })
    }
    pub fn edit_markdown_with_patch(
        &mut self,
        version: &WireVersion,
        edit: Edit,
    ) -> Result<Option<Patch>> {
        if !crate::version_eq(&self.version(), &version.to_vv()) {
            return Err(Error::VersionChanged);
        }
        if let Edit::Replace { id, from, to, text } = edit {
            return self.replace_source(id, from, to, &text).map(Some);
        }
        self.apply_markdown(edit)?;
        Ok(None)
    }
    /// Reject stale offsets before touching the live replica. Hosts keep the user's draft on error.
    pub fn edit_markdown(&mut self, version: &WireVersion, edit: Edit) -> Result<()> {
        self.edit_markdown_with_patch(version, edit).map(|_| ())
    }
    fn apply_markdown(&mut self, edit: Edit) -> Result<()> {
        use Edit::*;
        let (id, index) = match &edit {
            Publish {
                id,
                hash,
                source_hash,
                count,
            } => {
                let unit = self.unit(*id)?;
                if !section(&unit)?.is_empty() {
                    return Err(Error::HiddenPage(*id));
                }
                let blocks: Vec<_> = project(&unit, Some(&mut vec![]))?
                    .into_iter()
                    .map(|p| p.block)
                    .collect();
                if fingerprint(&blocks)? != *source_hash {
                    return Err(Error::VersionChanged);
                }
                return self.edit(true, |doc| {
                    crate::layout::publish(&unit, doc, *hash, *source_hash, *count)
                });
            }
            Insert { after, text } => {
                return self.insert_section(*after, text, false).map(|_| ());
            }
            Delete { id } | Restore { id } => {
                let masks = section(&self.unit(*id)?)?;
                if masks.get("init").is_some() || matches!(edit, Delete { .. }) && !masks.is_empty()
                {
                    return Err(Error::HiddenPage(*id));
                }
                if matches!(edit, Restore { .. }) && masks.is_empty() {
                    return Ok(());
                }
                return self.edit(true, |_| {
                    if matches!(edit, Delete { .. }) {
                        masks.insert(&Uuid::now_v7().to_string(), true)?;
                    } else {
                        for k in masks.keys() {
                            masks.delete(&k)?;
                        }
                    }
                    Ok(())
                });
            }
            RestoreBlock { id, target } => {
                let unit = self.unit(*id)?;
                if !section(&unit)?.is_empty() {
                    return Err(Error::HiddenPage(*id));
                }
                let block = record(&schema::child_map(&unit, "blocks")?, *target)?;
                let hidden = schema::child_map(&block, "hiddenBy")?;
                if hidden.get("init").is_some()
                    || schema::string(&block.get_value()["kind"])? == "textBlock"
                {
                    return Err(Error::Invalid("hidden embed"));
                }
                return self.edit(true, |_| {
                    for key in hidden.keys() {
                        hidden.delete(&key)?;
                    }
                    Ok(())
                });
            }
            Replace { .. } => unreachable!(),
            Draw { id, block, .. }
            | MoveBlock { id, block, .. }
            | RemoveBlock { id, block }
            | Resize { id, block, .. }
            | Embed { id, block, .. }
            | Write { id, block, .. }
            | Mark { id, block, .. }
            | Style { id, block, .. }
            | Check { id, block, .. }
            | Join { id, block } => (*id, *block),
        };
        let unit = self.unit(id)?;
        if !section(&unit)?.is_empty() {
            return Err(Error::HiddenPage(id));
        }
        let flow = schema::child_text(&unit, "flow")?;
        let blocks = schema::child_map(&unit, "blocks")?;
        let projected = project(&unit, None)?;
        let p = projected
            .get(index)
            .ok_or(Error::Invalid("section block"))?;
        if let MoveBlock { before, .. } = edit {
            if !matches!(p.block.kind.as_str(), "imageBlock" | "inkBlock")
                || before > projected.len()
            {
                return Err(Error::Invalid("move embed"));
            }
            if before == index || before == index + 1 {
                return Ok(());
            }
            let pos = projected
                .get(before)
                .map_or_else(|| flow.len_unicode(), |p| p.marker);
            let m = record(&blocks, p.block.id.ok_or(Error::Invalid("embed"))?)?;
            return self.edit(false, |doc| {
                let key = Uuid::now_v7().to_string();
                flow.insert(pos, "\u{fffc}")?;
                flow.mark(pos..pos + 1, "moveId", key.clone())?;
                // Keep the anchor addressable even if a peer references it after local undo.
                doc.set_next_commit_origin("init");
                doc.commit();
                m.insert("position", key)?;
                Ok(())
            });
        }
        if p.block.kind != "textBlock" {
            let m = record(&blocks, p.block.id.ok_or(Error::Invalid("embed"))?)?;
            return self.edit(matches!(edit, RemoveBlock { .. }), |doc| {
                match (p.block.kind.as_str(), edit) {
                    (_, RemoveBlock { .. }) => {
                        schema::child_map(&m, "hiddenBy")?
                            .insert(&Uuid::now_v7().to_string(), true)?;
                        Ok(())
                    }
                    ("imageBlock", Resize { size, .. }) if (0.1..=1.).contains(&size) => {
                        m.insert("widthRatio", size)?;
                        Ok(())
                    }
                    ("inkBlock", Resize { size, .. }) if (0.15..=4.).contains(&size) => {
                        m.insert("height", size)?;
                        Ok(())
                    }
                    (
                        "inkBlock",
                        Draw {
                            samples,
                            color,
                            width,
                            ..
                        },
                    ) => {
                        let points = crate::Points::new(
                            &samples
                                .into_iter()
                                .map(|[u, v, pressure]| crate::InkPoint { u, v, pressure })
                                .collect::<Vec<_>>(),
                        )?;
                        schema::append_stroke(
                            doc,
                            &schema::ink(&m)?,
                            points,
                            crate::Pen::new(color, width, crate::Pen::default().thinning())?,
                        )?;
                        Ok(())
                    }
                    (kind, Write { text, .. }) => {
                        let key = match kind {
                            "codeBlock" => "code",
                            "mathBlock" => "latex",
                            "imageBlock" => "alt",
                            _ => return Err(Error::Invalid("embed text")),
                        };
                        let field = schema::child_text(&m, key)?;
                        let (a, b, part) = diff(&p.block.text, &text);
                        if b > a {
                            field.delete(a, b - a)?;
                        }
                        if !part.is_empty() {
                            field.insert(a, part)?;
                        }
                        Ok(())
                    }
                    _ => Err(Error::Invalid("embed operation")),
                }
            });
        }
        if let Embed {
            offset, content, ..
        } = edit
        {
            let pos = p.raw(boundary(&p.block.text, offset)?);
            if let EmbedContent::ImageBlock { source, .. } = &content {
                crate::AssetHash::parse(&source.hash)?;
                crate::media::check_dimensions(source.width, source.height)?;
            }
            let refresh = matches!(content, EmbedContent::ImageBlock { .. });
            return self.edit(refresh, |doc| {
                insert_embed(doc, &flow, &blocks, pos, content)
            });
        }
        let current = || {
            record(
                &blocks,
                p.block.id.ok_or(Error::Invalid("implicit paragraph"))?,
            )
        };
        self.edit(false, |doc| match edit {
            Write { ref text, .. }
                if text == "\n"
                    && p.block.text.is_empty()
                    && p.block.style["type"] == "listItem" =>
            {
                current()?.insert("style", paragraph())?;
                Ok(())
            }
            Write { text, .. } => write(doc, &flow, &blocks, p, &text),
            Style { style: name, .. } => {
                let value = style(&name, 0)?;
                if p.block.id.is_none() {
                    return schema::reveal(doc, marker(&flow, &blocks, p.marker, &name, false, 0)?);
                }
                current()?.insert("style", value)?;
                Ok(())
            }
            Check { checked, .. } => {
                if p.block.style["listKind"] != "task" {
                    return Err(Error::Invalid("task"));
                }
                current()?.insert("checked", checked)?;
                Ok(())
            }
            Mark {
                start,
                end,
                mark,
                value,
                ..
            } => {
                if start >= end {
                    return Err(Error::Invalid("selection"));
                }
                let value = attribute(&mark, value)?;
                for r in p.selected(
                    boundary(&p.block.text, start)?,
                    boundary(&p.block.text, end)?,
                ) {
                    if let Some(v) = &value {
                        flow.mark(r, &mark, v.clone())?
                    } else {
                        flow.unmark(r, &mark)?
                    }
                }
                Ok(())
            }
            Join { .. } => {
                if p.block.style["type"] == "listItem"
                    || (p.block.style["type"] == "heading" && p.block.delimiters.first().is_some_and(|(i, token)| *i == 0 && token.starts_with('#')))
                    || p.block.style["quoteDepth"].as_i64().unwrap_or(0) > 0
                {
                    if let Some(depth) = p.block.style["depth"].as_i64().filter(|d| *d > 0) {
                        let kind = p.block.style["listKind"].as_str().unwrap();
                        let start = p.block.style["start"].as_i64().unwrap_or(1);
                        current()?.insert("style", loro_value!({"type":"listItem", "listKind":kind,"depth":(depth-1),"start":start}))?;
                    } else {
                        current()?.insert("style", paragraph())?;
                    }
                } else {
                    if index == 0 || projected[index - 1].block.kind != "textBlock" {
                        return Err(Error::Invalid("previous paragraph"));
                    }
                    schema::child_map(&current()?, "hiddenBy")?
                        .insert(&Uuid::now_v7().to_string(), true)?;
                }
                Ok(())
            }
            _ => unreachable!(),
        })
    }
}
