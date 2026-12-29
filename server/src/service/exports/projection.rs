//! Resolve visible destinations and image originals once per frozen rendering.
use super::{FrozenNote, RenderError};
use serde_json::Value;
use shared_core::{AssetHash, ExportUnit, ExportView, markdown::Block};
use std::collections::{BTreeSet, HashSet};

pub(super) struct Projection {
    pub view: ExportView,
    pub images: BTreeSet<AssetHash>,
    pub targets: HashSet<String>,
}

impl FrozenNote {
    pub(super) fn project(&self) -> Result<Projection, RenderError> {
        let view = self
            .note
            .export_view()
            .map_err(|e| RenderError::Render(e.to_string()))?;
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
        Ok(Projection {
            view,
            images,
            targets,
        })
    }
}

pub(super) fn marks(b: &Block) -> impl Iterator<Item = &Value> {
    b.style["marks"].as_array().into_iter().flatten()
}
pub(super) fn hash(b: &Block) -> Result<AssetHash, RenderError> {
    AssetHash::parse(
        b.style["source"]["hash"]
            .as_str()
            .ok_or(RenderError::InvalidOriginal)?,
    )
    .map_err(|_| RenderError::InvalidOriginal)
}

// Match web/src/links.ts. Stored link text is not permission to launch a URL.
pub(super) fn external_link(value: &str) -> Option<String> {
    let (scheme, rest) = value.split_once(':')?;
    let mail = scheme.eq_ignore_ascii_case("mailto");
    if !(mail
        || (rest.starts_with("//")
            && (scheme.eq_ignore_ascii_case("http") || scheme.eq_ignore_ascii_case("https"))))
        || value
            .chars()
            .any(|c| c.is_control() || c.is_whitespace() || "\u{feff}\"\\<>`".contains(c))
        || value
            .as_bytes()
            .windows(3)
            .any(|w| w.eq_ignore_ascii_case(b"%0a") || w.eq_ignore_ascii_case(b"%0d"))
    {
        return None;
    }
    let url = url::Url::parse(value).ok()?;
    let invalid = if mail {
        url.path().is_empty()
    } else {
        url.host().is_none() || !url.username().is_empty() || url.password().is_some()
    };
    (!invalid).then(|| url.into())
}
