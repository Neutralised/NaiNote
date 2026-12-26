//! Shared, ordered Markdown projection and editing intents. Blocks stay in one LoroText.
//! `after` is derived from the visible page order; it is never stored on the section.
use crate::{Error, NoteDoc, NoteReplica, Result, Uuid, WireVersion, schema};
use loro::{Container, LoroMap, LoroText, LoroValue, ToJson, ValueOrContainer, loro_value};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use unicode_segmentation::UnicodeSegmentation;

#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct Section {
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
    pub text: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub preview: Option<String>,
    pub style: Value,
    pub checked: bool,
    pub spans: Vec<Span>,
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
    pub preview: Option<String>,
}

#[derive(Debug, Deserialize)]
#[serde(tag = "op", rename_all = "camelCase")]
pub enum Edit {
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
    Move {
        id: Uuid,
        after: Option<Uuid>,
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
    let right = marker(flow, blocks, pos + 1, "paragraph", false)?;
    schema::reveal(doc, hidden)?;
    right.delete("init")?;
    Ok(())
}
fn paragraph() -> LoroValue {
    loro_value!({"type":"paragraph","quoteDepth":0})
}
fn style(name: &str) -> Result<LoroValue> {
    Ok(match name {
        "paragraph" => paragraph(),
        "quote" => loro_value!({"type":"paragraph","quoteDepth":1}),
        "bullet" | "ordered" | "task" => {
            loro_value!({"type":"listItem","listKind":name,"depth":0,"start":1})
        }
        "h1" | "h2" | "h3" | "h4" | "h5" | "h6" => {
            loro_value!({"type":"heading","level":(name.as_bytes()[1]-b'0') as i64})
        }
        _ => return Err(Error::Invalid("paragraph style")),
    })
}
fn prefix(line: &str) -> (&str, &str, bool) {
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
    ("paragraph", line, false)
}
fn record(blocks: &LoroMap, id: Uuid) -> Result<LoroMap> {
    match blocks.get(&id.to_string()) {
        Some(ValueOrContainer::Container(Container::Map(m))) => Ok(m),
        _ => Err(Error::Invalid("block record")),
    }
}
// Parse inline shortcuts only in newly inserted text, never reparse existing CRDT runs.
fn insert_text(flow: &LoroText, pos: usize, text: &str, fresh: bool) -> Result<usize> {
    let mut plain = String::new();
    let mut marks = vec![];
    let mut rest = text;
    let mut offset = 0;
    let tokens = [
        ("**", "bold"),
        ("~~", "strikethrough"),
        ("==", "highlight"),
        ("`", "code"),
        ("$", "math"),
        ("*", "italic"),
    ];
    while !rest.is_empty() {
        if let Some(tail) = rest.strip_prefix(r"\$") {
            plain.push('$');
            offset += 1;
            rest = tail;
            continue;
        }
        // Keep display math and backslash delimiters intact for the typesetter.
        // Otherwise the inner $...$ or a pair of * operators becomes an inline mark.
        if let Some(literal) = [("$$", "$$"), (r"\[", r"\]"), (r"\(", r"\)")]
            .iter()
            .find_map(|(open, close)| {
                let (_, tail) = rest.strip_prefix(open)?.split_once(close)?;
                Some(&rest[..rest.len() - tail.len()])
            })
        {
            plain.push_str(literal);
            offset += literal.chars().count();
            rest = &rest[literal.len()..];
            continue;
        }
        let matched = tokens.iter().find_map(|&(token, mark)| {
            let (inner, tail) = rest.strip_prefix(token)?.split_once(token)?;
            if mark == "math" {
                // Accept balanced padding ($ x $), but not currency such as $10 to $20.
                if inner.starts_with(char::is_whitespace) != inner.ends_with(char::is_whitespace)
                    || inner.ends_with('\\')
                    || tail.starts_with(|c: char| c.is_ascii_digit())
                {
                    return None;
                }
                return (!inner.trim().is_empty()).then_some((mark, inner.trim(), tail));
            }
            (!inner.is_empty() && inner.trim() == inner).then_some((mark, inner, tail))
        });
        if let Some((mark, inner, tail)) = matched {
            let end = offset + inner.chars().count();
            marks.push((pos + offset..pos + end, mark));
            plain.push_str(inner);
            offset = end;
            rest = tail;
        } else {
            let ch = rest.chars().next().unwrap();
            plain.push(ch);
            offset += 1;
            rest = &rest[ch.len_utf8()..];
        }
    }
    if offset > 0 {
        flow.insert(pos, &plain)?;
        if fresh {
            for key in [
                "bold",
                "italic",
                "strikethrough",
                "highlight",
                "code",
                "math",
                "link",
            ] {
                flow.unmark(pos..pos + offset, key)?;
            }
        }
    }
    for (range, key) in marks {
        flow.mark(
            range,
            key,
            if key == "highlight" {
                LoroValue::from(0xffffdf80u32)
            } else {
                LoroValue::Bool(true)
            },
        )?;
    }
    Ok(offset)
}
fn marker(
    flow: &LoroText,
    blocks: &LoroMap,
    pos: usize,
    kind: &str,
    checked: bool,
) -> Result<LoroMap> {
    let id = Uuid::now_v7().to_string();
    let block = blocks.insert_container(&id, LoroMap::new())?;
    block.insert("kind", "textBlock")?;
    block.insert("style", style(kind)?)?;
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
                text: String::new(),
                preview: None,
                style: json!({"type":"paragraph","quoteDepth":0}),
                checked: false,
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
    let rich = flow.get_richtext_value();
    let mut output: Vec<Projected> = vec![];
    let mut pos = 0;
    for delta in rich.as_list().ok_or(Error::Invalid("flow"))?.iter() {
        let insert = schema::string(&delta["insert"])?;
        let attrs = delta
            .as_map()
            .and_then(|d| d.get("attributes"))
            .and_then(|a| a.as_map());
        if let Some(value) = attrs
            .and_then(|a| a.get("blockId"))
            .filter(|v| !v.is_null())
        {
            let id = crate::parse_id(schema::string(value)?)?;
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
                            b.text = schema::child_text(&m, "code")?.to_string();
                            b.style = json!({"language":schema::string(&fields["language"])?});
                        }
                        "mathBlock" => {
                            b.text = schema::child_text(&m, "latex")?.to_string();
                            b.preview =
                                crate::math_preview::preview(&b.text).filter(|v| v != &b.text);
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
            let attrs = Value::Object(
                a.iter()
                    .filter(|(_, v)| !v.is_null() && **v != LoroValue::Bool(false))
                    .map(|(k, v)| (k.to_string(), v.to_json_value()))
                    .collect(),
            );
            p.block.spans.push(Span {
                start,
                end: p.utf16,
                preview: if attrs["math"] == true && attrs["code"] != true {
                    crate::math_preview::preview(insert).filter(|v| v != insert)
                } else {
                    None
                },
                attrs,
            });
        }
    }
    if output.is_empty() {
        output.push(Projected::new(None, pos));
    }
    Ok(output)
}
fn fingerprint(blocks: &[Block]) -> Result<crate::AssetHash> {
    let bytes = serde_json::to_vec(blocks).map_err(|_| Error::Invalid("chapter content"))?;
    Ok(crate::AssetHash::digest(&bytes))
}
impl NoteReplica {
    /// Ordered chapters for export and readers. Skip `deleted` entries for publication.
    pub fn markdown(&self) -> Result<Vec<Section>> {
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
                let mut removed = vec![];
                let blocks: Vec<_> = project(&unit, Some(&mut removed))?
                    .into_iter()
                    .map(|p| p.block)
                    .collect();
                sections.push(Section {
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
fn insertion(doc: &loro::LoroDoc, after: Option<Uuid>) -> Result<usize> {
    let start = anchor(doc, after)?;
    let units = doc.get_movable_list("units");
    for (i, unit) in schema::maps(&units).enumerate().skip(start) {
        let unit = unit?;
        if schema::string(&unit.get_value()["kind"])? != "markdownSection"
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
    let (kind, body, checked) = prefix(&text);
    let (start, end, insert) = diff(&p.block.text, body);
    let mut at = p.raw(start);
    let mut lines = insert.split('\n');
    let first = lines.next().unwrap();
    let mut hidden = Vec::new();
    let mut parts = vec![first];
    let implicit = p.block.id.is_none() && kind != "paragraph";
    if implicit {
        hidden.push(marker(flow, blocks, p.marker, kind, checked)?);
        at += 1;
    }
    let list = p.block.style["listKind"].as_str();
    for (i, line) in lines.enumerate() {
        let (mut name, plain, check) = prefix(line);
        if name == "paragraph" {
            name = list.unwrap_or(if matches!(kind, "task" | "bullet" | "ordered") {
                kind
            } else {
                "paragraph"
            });
        }
        hidden.push(marker(flow, blocks, at + i, name, check)?);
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
        m.insert("style", style(kind)?)?;
        if kind == "task" {
            m.insert("checked", checked)?;
        }
    }
    for range in p.selected(start, end).into_iter().rev() {
        flow.delete(range.start + shift, range.len())?;
    }
    for (i, part) in parts.iter().enumerate().rev() {
        if !part.is_empty() {
            insert_text(flow, at + i, part, i > 0)?;
        }
    }
    Ok(())
}
impl NoteDoc {
    /// Reject stale offsets before touching the live replica. Hosts keep the user's draft on error.
    pub fn edit_markdown(&mut self, version: &WireVersion, edit: Edit) -> Result<()> {
        if !crate::version_eq(&self.version(), &version.to_vv()) {
            return Err(Error::VersionChanged);
        }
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
                return self.edit(false, |doc| {
                    let pos = insertion(doc, *after)?;
                    let m = doc
                        .get_movable_list("units")
                        .insert_container(pos, LoroMap::new())?;
                    m.insert("kind", "markdownSection")?;
                    m.insert_container("layers", loro::LoroMovableList::new())?;
                    m.insert("unitId", Uuid::now_v7().to_string())?;
                    let mask = m.insert_container("hiddenBy", LoroMap::new())?;
                    mask.insert("init", true)?;
                    let flow = m.insert_container("flow", LoroText::new())?;
                    let blocks = m.insert_container("blocks", LoroMap::new())?;
                    // Insert from the right so trailing styles never expand into the next paragraph.
                    for line in text.replace("\r\n", "\n").replace('\r', "\n").rsplit('\n') {
                        let (kind, plain, checked) = prefix(line);
                        marker(&flow, &blocks, 0, kind, checked)?.delete("init")?;
                        if !plain.is_empty() {
                            insert_text(&flow, 1, plain, false)?;
                        }
                    }
                    schema::reveal(doc, mask)
                });
            }
            Delete { id } | Restore { id } => {
                let masks = section(&self.unit(*id)?)?;
                if masks.get("init").is_some() {
                    return Err(Error::HiddenPage(*id));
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
            Move { id, after } => {
                if !section(&self.unit(*id)?)?.is_empty() {
                    return Err(Error::HiddenPage(*id));
                }
                return self.edit(false, |doc| {
                    let from = anchor(doc, Some(*id))? - 1;
                    let to = insertion(doc, *after)?;
                    let target = to - usize::from(to > from);
                    if from != target {
                        doc.get_movable_list("units").mov(from, target)?;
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
            Draw { id, block, .. }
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
                let value = style(&name)?;
                if p.block.id.is_none() {
                    return schema::reveal(doc, marker(&flow, &blocks, p.marker, &name, false)?);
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
                    || p.block.style["quoteDepth"].as_i64().unwrap_or(0) > 0
                {
                    current()?.insert("style", paragraph())?;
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
