//! Resolve visible destinations and image originals once per frozen rendering.
use super::Error;
use serde_json::Value;
use shared_core::{AssetHash, ExportUnit, ExportView, markdown::Block};
use std::collections::{BTreeSet, HashSet};

pub struct Projection {
    pub view: ExportView,
    pub images: BTreeSet<AssetHash>,
    pub targets: HashSet<String>,
}

impl Projection {
    pub fn new(view: ExportView) -> Result<Self, Error> {
        let mut images = BTreeSet::new();
        let mut targets = HashSet::new();
        let mut refs = HashSet::new();
        for unit in &view.units {
            let id = match unit {
                ExportUnit::Page(p, _) => p.unit_id,
                ExportUnit::Markdown { section, .. } => {
                    for b in &section.blocks {
                        if b.kind == "imageBlock" {
                            images.insert(hash(b)?);
                        }
                        if let Some(id) = b.id {
                            targets.insert(format!("#block:{id}"));
                        }
                        refs.extend(internal_links(b));
                    }
                    section.id
                }
            };
            targets.insert(format!("#unit:{id}"));
        }
        targets.retain(|s| refs.contains(s.as_str()));
        Ok(Projection {
            view,
            images,
            targets,
        })
    }
}

pub fn internal_links(b: &Block) -> impl Iterator<Item = &str> {
    b.spans
        .iter()
        .filter_map(|s| s.attrs["link"].as_str())
        .chain(
            marks(b)
                .filter(|m| m[2] == "link")
                .filter_map(|m| m[3].as_str()),
        )
        .filter(|link| link.starts_with('#'))
}

pub fn marks(b: &Block) -> impl Iterator<Item = &Value> {
    b.style["marks"].as_array().into_iter().flatten()
}
pub fn hash(b: &Block) -> Result<AssetHash, Error> {
    AssetHash::parse(
        b.style["source"]["hash"]
            .as_str()
            .ok_or(Error::InvalidOriginal)?,
    )
    .map_err(|_| Error::InvalidOriginal)
}
