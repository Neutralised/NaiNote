//! Validate the operations themselves. Checking only the final projection
//! would let a rewrite pass when creation and replacement arrive together.

use std::collections::{HashMap, HashSet};

use loro::{
    Container, ContainerID, Index, JsonMapOp, JsonMovableListOp, JsonOpContent, JsonTreeOp,
    LoroDoc, LoroValue,
};

use crate::{Error, Result};

// Use the structural position rather than trusting a mutable kind value.
// Child identities are fixed too: replacement would orphan offline edits.
fn note_fixed_fields(doc: &LoroDoc, id: &ContainerID) -> &'static [&'static str] {
    let path = doc.get_path_to_container(id);
    match path.as_deref() {
        Some([(_, Index::Key(root))]) if root.as_str() == "meta" => &["docId"],
        Some([(_, Index::Key(root)), (_, Index::Seq(_))]) if root.as_str() == "units" => &[
            "unitId", "kind", "role", "hiddenBy", "height", "source", "ink", "flow", "blocks",
            "layers",
        ],
        Some([.., (_, Index::Key(key)), (_, Index::Seq(_))]) if key.as_str() == "layers" => {
            &["unitId", "index", "ink"]
        }
        Some([.., (_, Index::Key(key)), (_, Index::Seq(_))]) if key.as_str() == "ink" => {
            &["objectId", "erasedSpans"]
        }
        Some([.., (_, Index::Key(key)), (_, Index::Key(_))]) if key.as_str() == "blocks" => {
            &["kind", "hiddenBy", "ink", "source", "alt", "code", "latex"]
        }
        Some([(_, Index::Key(root)), .., (_, Index::Node(_))]) if root.as_str() == "outline" => {
            &["bookmarkId", "hiddenBy"]
        }
        _ => &[],
    }
}

fn is_ink_object_map(doc: &LoroDoc, id: &ContainerID) -> bool {
    matches!(
        doc.get_path_to_container(id).as_deref(),
        Some([.., (_, Index::Key(key)), (_, Index::Seq(_))]) if key.as_str() == "ink"
    )
}

fn is_note_blocks_map(doc: &LoroDoc, id: &ContainerID) -> bool {
    matches!(
        doc.get_path_to_container(id).as_deref(),
        Some([(_, Index::Key(root)), (_, Index::Seq(_)), (_, Index::Key(blocks))])
            if root.as_str() == "units" && blocks.as_str() == "blocks"
    )
}

/// Topological identity of an ink object's `geometry` (`docs/ink_engine.md` §184).
///
/// Freehand `stroke` geometry is strictly write-once. Geometric shapes may replace
/// `geometry` when dragging control points, provided `kind` and vertex count are preserved.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum GeometryTopology {
    Stroke,
    Line,
    Arrow,
    Rectangle,
    Ellipse,
    Arc,
    Polyline(Option<usize>),
    Polygon(Option<usize>),
    Unknown,
}

impl GeometryTopology {
    fn from_loro(value: &LoroValue) -> Self {
        let Some(map) = value.as_map() else {
            return Self::Unknown;
        };
        let Some(kind) = map.get("kind").and_then(LoroValue::as_string) else {
            return Self::Unknown;
        };
        match kind.as_str() {
            "stroke" => Self::Stroke,
            "line" => Self::Line,
            "arrow" => Self::Arrow,
            "rectangle" => Self::Rectangle,
            "ellipse" => Self::Ellipse,
            "arc" => Self::Arc,
            "polyline" => Self::Polyline(
                map.get("vertices")
                    .and_then(LoroValue::as_list)
                    .map(|l| l.len()),
            ),
            "polygon" => Self::Polygon(
                map.get("vertices")
                    .and_then(LoroValue::as_list)
                    .map(|l| l.len()),
            ),
            _ => Self::Unknown,
        }
    }

    fn can_replace(self, existing: Self) -> bool {
        match (existing, self) {
            (Self::Line, Self::Line)
            | (Self::Arrow, Self::Arrow)
            | (Self::Rectangle, Self::Rectangle)
            | (Self::Ellipse, Self::Ellipse)
            | (Self::Arc, Self::Arc) => true,
            (Self::Polyline(Some(a)), Self::Polyline(Some(b))) => a == b,
            (Self::Polygon(Some(a)), Self::Polygon(Some(b))) => a == b,
            _ => false,
        }
    }
}

fn previous_ink_geometry(prefix: &LoroDoc, container: &ContainerID) -> Option<GeometryTopology> {
    if !prefix.has_container(container) {
        return None;
    }
    let Some(Container::Map(map)) = prefix.get_container(container.clone()) else {
        return Some(GeometryTopology::Unknown);
    };
    let val = map.get_value();
    let Some(fields) = val.as_map() else {
        return Some(GeometryTopology::Unknown);
    };
    fields.get("geometry").map(GeometryTopology::from_loro)
}

fn check_roots(doc: &LoroDoc, previous: Option<&LoroDoc>) -> Result<loro::JsonSchema> {
    if doc.is_shallow() {
        return Err(Error::Invalid("incomplete replica history"));
    }
    let since = previous.map(LoroDoc::oplog_vv).unwrap_or_default();
    let delta = doc.export_json_updates_without_peer_compression(&since, &doc.oplog_vv())?;
    let roots = delta
        .changes
        .iter()
        .filter(|change| change.id.counter == 0 && change.deps.is_empty())
        .count();
    if since.is_empty() && roots == 0 {
        return Err(Error::Invalid("empty history"));
    }
    // A fresh replica has one creator. An update must share that history.
    if roots > 1 || (roots == 1 && !since.is_empty()) {
        return Err(Error::WrongDocument);
    }
    Ok(delta)
}

/// On untrusted recovery there is no trusted prefix. When recovering from a
/// server-verified checkpoint or merging into a live replica, inspect only
/// operations missing from `previous`.
pub fn check(doc: &LoroDoc, previous: Option<&LoroDoc>) -> Result<()> {
    let delta = check_roots(doc, previous)?;

    let mut fields_by_map = HashMap::new();
    let mut blocks_maps = HashMap::new();
    let mut ink_maps = HashMap::new();
    let mut ink_geometries: HashMap<&ContainerID, GeometryTopology> = HashMap::new();
    let mut initialized = HashSet::new();
    let mut initialized_blocks = HashSet::new();

    for op in delta.changes.iter().flat_map(|change| &change.ops) {
        let (key, inserted_value) = match &op.content {
            JsonOpContent::MovableList(
                JsonMovableListOp::Delete { .. } | JsonMovableListOp::Set { .. },
            ) => {
                return Err(Error::Immutable("list element"));
            }
            JsonOpContent::Tree(JsonTreeOp::Delete { .. }) => {
                return Err(Error::Immutable("outline node"));
            }
            JsonOpContent::Map(JsonMapOp::Delete { key }) => (key, None),
            JsonOpContent::Map(JsonMapOp::Insert { key, value }) => (key, Some(value)),
            _ => continue,
        };
        let deleted = inserted_value.is_none();

        let is_blocks = *blocks_maps
            .entry(&op.container)
            .or_insert_with(|| is_note_blocks_map(doc, &op.container));
        if is_blocks {
            if deleted || !initialized_blocks.insert((&op.container, key.as_str())) {
                return Err(Error::Immutable("block"));
            }
            if let Some(prefix) = previous
                && let Some(Container::Map(existing)) = prefix.get_container(op.container.clone())
                && existing.get(key).is_some()
            {
                return Err(Error::Immutable("block"));
            }
            continue;
        }

        if key == "geometry"
            && *ink_maps
                .entry(&op.container)
                .or_insert_with(|| is_ink_object_map(doc, &op.container))
        {
            let Some(new_val) = inserted_value else {
                return Err(Error::Immutable("geometry"));
            };
            let next_topo = GeometryTopology::from_loro(new_val);
            let prior_topo = ink_geometries
                .get(&op.container)
                .copied()
                .or_else(|| previous.and_then(|p| previous_ink_geometry(p, &op.container)));
            if let Some(prev) = prior_topo
                && !next_topo.can_replace(prev)
            {
                return Err(Error::Immutable("geometry"));
            }
            ink_geometries.insert(&op.container, next_topo);
            continue;
        }

        let fields = fields_by_map
            .entry(&op.container)
            .or_insert_with(|| note_fixed_fields(doc, &op.container));
        let Some(&field) = fields.iter().find(|&&name| name == key) else {
            continue;
        };
        // Count writes across both the verified prefix and this batch. Even
        // a write subsequently overwritten by another peer counts here.
        if deleted
            || previous.is_some_and(|prefix| prefix.has_container(&op.container))
            || !initialized.insert((&op.container, field))
        {
            return Err(Error::Immutable(field));
        }
    }
    Ok(())
}

/// Validate workspace operations. Ordinary clients may never write or clear
/// `purged`, and tree nodes may never be physically deleted from `entries`.
pub fn check_workspace(
    doc: &LoroDoc,
    previous: Option<&LoroDoc>,
    allow_server_purge: bool,
) -> Result<()> {
    #[derive(Clone, Copy)]
    enum WorkspaceMapKind {
        Meta,
        Entry,
        Other,
    }

    let delta = check_roots(doc, previous)?;
    let mut map_kinds = HashMap::new();
    let mut initialized = HashSet::new();

    for op in delta.changes.iter().flat_map(|change| &change.ops) {
        match &op.content {
            JsonOpContent::Tree(JsonTreeOp::Delete { .. }) => {
                return Err(Error::Immutable("workspace entry"));
            }
            JsonOpContent::MovableList(
                JsonMovableListOp::Delete { .. } | JsonMovableListOp::Set { .. },
            ) => {
                return Err(Error::Immutable("list element"));
            }
            JsonOpContent::Map(map_op) => {
                let (key, deleted) = match map_op {
                    JsonMapOp::Delete { key } => (key.as_str(), true),
                    JsonMapOp::Insert { key, .. } => (key.as_str(), false),
                };
                let kind = *map_kinds.entry(&op.container).or_insert_with(|| {
                    match doc.get_path_to_container(&op.container).as_deref() {
                        Some([(_, Index::Key(root))]) if root.as_str() == "meta" => {
                            WorkspaceMapKind::Meta
                        }
                        Some([(_, Index::Key(root)), .., (_, Index::Node(_))])
                            if root.as_str() == "entries" =>
                        {
                            WorkspaceMapKind::Entry
                        }
                        _ => WorkspaceMapKind::Other,
                    }
                });

                match kind {
                    WorkspaceMapKind::Meta if key == "schemaVersion" => {
                        if deleted
                            || previous.is_some_and(|prefix| prefix.has_container(&op.container))
                            || !initialized.insert((&op.container, "schemaVersion"))
                        {
                            return Err(Error::Immutable("schemaVersion"));
                        }
                    }
                    WorkspaceMapKind::Entry => {
                        if key == "purged" {
                            if !allow_server_purge {
                                return Err(Error::PermissionDenied("purged"));
                            }
                            if deleted {
                                return Err(Error::Immutable("purged"));
                            }
                        } else if matches!(key, "kind" | "folderId" | "docId")
                            && (deleted
                                || previous
                                    .is_some_and(|prefix| prefix.has_container(&op.container))
                                || !initialized.insert((&op.container, key)))
                        {
                            let field = match key {
                                "kind" => "kind",
                                "folderId" => "folderId",
                                _ => "docId",
                            };
                            return Err(Error::Immutable(field));
                        }
                    }
                    _ => {}
                }
            }
            _ => {}
        }
    }
    Ok(())
}
