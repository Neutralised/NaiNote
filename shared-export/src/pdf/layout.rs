use super::*;
use serde::{Deserialize, Serialize};
use shared_core::markdown::Block;
#[derive(Deserialize)]
pub struct Positions {
    pub headings: Vec<String>,
    pub links: Vec<(usize, String, f64, f64, f64, f64)>,
    pub anchors: Vec<(usize, f64, f64)>,
    pub pictures: Vec<(usize, usize, f64, f64, f64, f64)>,
}
#[derive(Serialize)]
struct Request<'a> {
    blocks: Vec<Paragraph<'a>>,
    targets: HashSet<&'a str>,
    images: HashMap<AssetHash, [u32; 2]>,
    size: Point,
    reflow: bool,
}
#[derive(Serialize)]
struct Paragraph<'a> {
    kind: &'a str,
    text: &'a str,
    style: &'a serde_json::Value,
    checked: bool,
    emoji: bool,
    spans: &'a [shared_core::markdown::Span],
}
pub fn request(
    blocks: &[Block],
    pictures: &HashMap<AssetHash, picture::Picture>,
    destinations: &HashMap<String, Option<Ref>>,
    size: Point,
    reflow: bool,
) -> Result<Vec<u8>> {
    // Send only the visible destinations referenced by this chapter.
    let mut targets = HashSet::new();
    let mut images = HashMap::new();
    for b in blocks {
        targets.extend(projection::internal_links(b).filter(|key| destinations.contains_key(*key)));
        // Ink geometry is rendered by Rust. Avoid duplicating it in the child heap.
        if b.kind == "imageBlock" {
            let hash = projection::hash(b)?;
            images.insert(
                hash,
                pictures
                    .get(&hash)
                    .ok_or(RenderError::InvalidOriginal)?
                    .size,
            );
        }
    }
    let blocks = blocks
        .iter()
        .map(|b| Paragraph {
            kind: &b.kind,
            text: &b.text,
            style: &b.style,
            checked: b.checked,
            emoji: b.emoji,
            spans: &b.spans,
        })
        .collect();
    let data = serde_json::to_vec(&Request {
        targets,
        blocks,
        images,
        size,
        reflow,
    })
    .map_err(fail)?;
    if data.len() > 64 << 20 {
        return Err(fail("chapter too large"));
    }
    Ok(data)
}
