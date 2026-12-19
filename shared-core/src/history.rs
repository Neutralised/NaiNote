//! Validate the operations themselves. Checking only the final projection
//! would let a rewrite pass when creation and replacement arrive together.

use std::collections::{HashMap, HashSet};

use loro::{ContainerID, Index, JsonMapOp, JsonMovableListOp, JsonOpContent, LoroDoc};

use crate::{Error, Result};

// Use the structural position rather than trusting a mutable kind value.
// Child identities are fixed too: replacement would orphan offline edits.
fn fixed_fields(doc: &LoroDoc, id: &ContainerID) -> &'static [&'static str] {
    let path = doc.get_path_to_container(id);
    match path.as_deref() {
        Some([(_, Index::Key(root))]) if root.as_str() == "meta" => &["docId"],
        Some([(_, Index::Key(root)), (_, Index::Seq(_))]) if root.as_str() == "units" => &[
            "unitId", "kind", "hiddenBy", "height", "source", "ink", "flow", "blocks",
        ],
        Some([.., (_, Index::Key(key)), (_, Index::Seq(_))]) if key.as_str() == "ink" => {
            &["objectId", "geometry", "erasedSpans"]
        }
        Some([.., (_, Index::Key(key)), (_, Index::Key(_))]) if key.as_str() == "blocks" => {
            &["kind", "hiddenBy", "ink"]
        }
        _ => &[],
    }
}

/// On recovery there is no trusted prefix. During synchronization, inspect
/// only operations missing from the already checked live session.
pub fn check(doc: &LoroDoc, previous: Option<&LoroDoc>) -> Result<()> {
    if doc.is_shallow() {
        return Err(Error::Invalid("incomplete note history"));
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

    let mut fields_by_map = HashMap::new();
    let mut initialized = HashSet::new();
    for op in delta.changes.iter().flat_map(|change| &change.ops) {
        let (key, deleted) = match &op.content {
            JsonOpContent::MovableList(
                JsonMovableListOp::Delete { .. } | JsonMovableListOp::Set { .. },
            ) => {
                return Err(Error::Immutable("list element"));
            }
            JsonOpContent::Map(JsonMapOp::Delete { key }) => (key, true),
            JsonOpContent::Map(JsonMapOp::Insert { key, .. }) => (key, false),
            _ => continue,
        };
        let fields = fields_by_map
            .entry(&op.container)
            .or_insert_with(|| fixed_fields(doc, &op.container));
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
