//! The directory is always read and updated under the host's workspace transaction.
use crate::{Result, hash};
use serde::{Deserialize, Serialize};
use shared_core::{PurgeMember, Uuid, WireVersion, WorkspaceDoc, WorkspaceEntryKind, parse_id};

#[derive(Serialize, Deserialize)]
struct Header {
    peer: Option<u64>,
    #[serde(default)]
    cloud: bool,
    next: i32,
    version: Vec<u8>,
    size: usize,
    sha: String,
}
#[derive(Deserialize)]
#[serde(tag = "type", rename_all = "camelCase")]
enum Change {
    Add {
        id: String,
        title: String,
        parent: Option<String>,
    },
    Folder {
        title: String,
        parent: Option<String>,
    },
    Move {
        id: String,
        parent: Option<String>,
    },
    Rename {
        id: String,
        title: String,
    },
    Trash {
        id: String,
        trashed: bool,
    },
}
#[derive(Serialize)]
pub struct Item {
    pub parent: Option<String>,
    pub folder: bool,
    pub id: String,
    pub title: String,
    pub trashed: bool,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PurgeRequest {
    request_id: Uuid,
    target_id: Uuid,
    workspace_version: WireVersion,
    pub members: Vec<PurgeMember>,
}

#[derive(Serialize)]
pub struct PurgePreview {
    pub paths: Vec<String>,
    pub body: PurgeRequest,
}

// Both hosts take the paths and the request from the same ordered projection.
// They must fill the note versions before showing the confirmation.
pub fn prepare_purge(data: &[u8], target: Uuid) -> Result<Option<PurgePreview>> {
    let (doc, cloud) = load(data)?;
    if !cloud {
        return Err("missing cloud workspace".into());
    }
    if !doc.entry(target).is_some_and(|entry| entry.in_trash) {
        return Ok(None);
    }
    let mut folders = std::collections::HashMap::new();
    let mut paths = Vec::new();
    let mut members = Vec::new();
    for item in doc.entries() {
        let (path, included) = match item.parent_id {
            Some(parent) => {
                let (prefix, inside) = folders.get(&parent).ok_or("missing parent")?;
                (
                    format!("{prefix} / {}", item.name),
                    item.id == target || *inside,
                )
            }
            None => (item.name.clone(), item.id == target),
        };
        if item.kind == WorkspaceEntryKind::Folder {
            folders.insert(item.id, (path.clone(), included));
        }
        if included {
            paths.push(path);
            members.push(PurgeMember {
                id: item.id,
                parent_id: item.parent_id,
                kind: item.kind,
                version: None,
            });
        }
    }
    Ok(Some(PurgePreview {
        paths,
        body: PurgeRequest {
            request_id: Uuid::now_v7(),
            target_id: target,
            workspace_version: WireVersion::from_vv(&doc.version())?,
            members,
        },
    }))
}

#[cfg(target_arch = "wasm32")]
#[wasm_bindgen::prelude::wasm_bindgen]
pub fn purge_preview(data: &[u8], target: &str) -> std::result::Result<String, String> {
    let target = parse_id(target).map_err(|e| e.to_string())?;
    let preview = prepare_purge(data, target).map_err(|e| e.to_string())?;
    serde_json::to_string(&preview).map_err(|e| e.to_string())
}

// Keep large Loro payloads binary and never round a u64 through JS numbers.
fn load(data: &[u8]) -> Result<(WorkspaceDoc, bool)> {
    if data.is_empty() {
        return Ok((WorkspaceDoc::new()?, false));
    }
    let split = data
        .iter()
        .position(|b| *b == b'\n')
        .ok_or("missing workspace header")?;
    let header: Header = serde_json::from_slice(&data[..split])?;
    let bytes = &data[split + 1..];
    if bytes.len() != header.size || hash(bytes) != header.sha {
        return Err("workspace integrity check failed".into());
    }
    if !header.cloud && header.peer.is_none() {
        return Err("missing workspace writer".into());
    }
    let doc = WorkspaceDoc::recover_checkpoint(bytes, &header.version, header.peer, header.next)?;
    Ok((doc, header.cloud))
}

#[cfg_attr(target_arch = "wasm32", wasm_bindgen::prelude::wasm_bindgen)]
pub fn directory(data: &[u8]) -> std::result::Result<String, String> {
    serde_json::to_string(&directory_items(data)?).map_err(|e| e.to_string())
}

pub fn directory_items(data: &[u8]) -> std::result::Result<Vec<Item>, String> {
    let (doc, _) = load(data).map_err(|e| e.to_string())?;
    let items = doc
        .entries()
        .iter()
        .map(|n| Item {
            id: n.id.to_string(),
            parent: n.parent_id.map(|id| id.to_string()),
            folder: n.kind == shared_core::WorkspaceEntryKind::Folder,
            title: n.name.clone(),
            trashed: n.in_trash,
        })
        .collect::<Vec<_>>();
    Ok(items)
}
#[cfg_attr(target_arch = "wasm32", wasm_bindgen::prelude::wasm_bindgen)]
pub fn change_directory(data: &[u8], change: &str) -> std::result::Result<Vec<u8>, String> {
    update(data, change, false).map_err(|e| e.to_string())
}
pub(super) fn update(data: &[u8], change: &str, retry: bool) -> Result<Vec<u8>> {
    let (mut doc, cloud) = load(data)?;
    match serde_json::from_str(change)? {
        Change::Add { id, title, parent } => {
            // Only rescue a creation that already owns the writer. A fresh creation
            // must validate its original destination before replacing that writer.
            let parent = parent.as_deref().map(parse_id).transpose()?;
            let parent = parent.filter(|id| !retry || doc.entry(*id).is_some_and(|e| !e.in_trash));
            doc.add_note(parse_id(&id)?, &title, parent)?;
        }
        Change::Folder { title, parent } => {
            doc.create_folder(parent.as_deref().map(parse_id).transpose()?, &title)?;
        }
        Change::Move { id, parent } => {
            doc.move_entry(parse_id(&id)?, parent.as_deref().map(parse_id).transpose()?)?;
        }
        Change::Rename { id, title } => doc.rename(parse_id(&id)?, &title)?,
        Change::Trash { id, trashed } => doc.set_trashed(parse_id(&id)?, trashed)?,
    }
    save(&doc, cloud)
}
fn save(doc: &WorkspaceDoc, cloud: bool) -> Result<Vec<u8>> {
    let snapshot = doc.snapshot()?;
    let (peer, next) = doc.writer();
    let mut bytes = serde_json::to_vec(&Header {
        peer: (next != 0).then_some(peer),
        cloud,
        next,
        version: doc.version().encode(),
        size: snapshot.len(),
        sha: hash(&snapshot),
    })?;
    bytes.push(b'\n');
    bytes.extend(snapshot);
    Ok(bytes)
}

/// An empty return value means this account still needs a server snapshot.
#[cfg_attr(target_arch = "wasm32", wasm_bindgen::prelude::wasm_bindgen)]
pub fn directory_version(data: &[u8]) -> std::result::Result<String, String> {
    let (doc, cloud) = load(data).map_err(|e| e.to_string())?;
    if !cloud {
        return Ok(String::new());
    }
    WireVersion::from_vv(&doc.version())
        .and_then(|v| v.to_json_string())
        .map_err(|e| e.to_string())
}

#[cfg_attr(target_arch = "wasm32", wasm_bindgen::prelude::wasm_bindgen)]
pub fn merge_directory(data: &[u8], remote: &[u8]) -> std::result::Result<Vec<u8>, String> {
    fn merge(data: &[u8], remote: &[u8]) -> Result<Vec<u8>> {
        let (mut doc, cloud) = load(data)?;
        if cloud {
            doc.merge_remote(remote)?;
        } else {
            let mut server = WorkspaceDoc::from_snapshot(remote)?;
            server.adopt_local(&doc)?;
            doc = server;
        }
        save(&doc, true)
    }
    merge(data, remote).map_err(|e| e.to_string())
}

#[cfg_attr(target_arch = "wasm32", wasm_bindgen::prelude::wasm_bindgen)]
pub fn directory_updates(data: &[u8], version: &str) -> std::result::Result<Vec<u8>, String> {
    let (doc, cloud) = load(data).map_err(|e| e.to_string())?;
    if !cloud {
        return Err("missing cloud workspace".into());
    }
    let base = WireVersion::from_json_str(version)
        .map_err(|e| e.to_string())?
        .to_vv();
    if shared_core::version_leq(&doc.version(), &base) {
        return Ok(vec![]);
    }
    doc.updates_since(&base).map_err(|e| e.to_string())
}

#[cfg_attr(target_arch = "wasm32", wasm_bindgen::prelude::wasm_bindgen)]
pub fn covers(version: &str, have: &str) -> std::result::Result<bool, String> {
    let parse = |s: &str| WireVersion::from_json_str(s).map_err(|e| e.to_string());
    Ok(parse(have)?.leq(&parse(version)?))
}

#[cfg(test)]
mod tests {
    use super::*;
    use shared_core::{NoteDoc, WorkspaceReplica};

    #[test]
    fn preview_freezes_only_the_selected_trashed_subtree() -> Result<()> {
        let mut doc = WorkspaceDoc::new()?;
        let root = doc.create_folder(None, "课程")?;
        let target = doc.create_folder(Some(root), "练习")?;
        let note = Uuid::now_v7();
        doc.add_note(note, "题目", Some(target))?;
        doc.add_note(Uuid::now_v7(), "旁支", Some(root))?;
        assert!(prepare_purge(&save(&doc, true)?, target)?.is_none());
        doc.set_trashed(root, true)?;
        let data = save(&doc, true)?;
        let preview = prepare_purge(&data, target)?.unwrap();
        assert_eq!(preview.paths, ["课程 / 练习", "课程 / 练习 / 题目"]);
        assert_eq!(preview.body.members[0].parent_id, Some(root));
        assert_eq!(preview.body.members[1].parent_id, Some(target));
        assert_eq!(preview.body.members[1].id, note);
        assert_eq!(
            preview.body.workspace_version.to_json_string()?,
            directory_version(&data)?
        );
        Ok(())
    }

    #[test]
    fn only_a_retry_can_rescue_a_note_with_a_missing_parent() -> Result<()> {
        let mut doc = WorkspaceDoc::new()?;
        let folder = doc.create_folder(None, "课程")?;
        let seed = serde_json::json!({"parent":folder,"title":"复习","pages":[]});
        let note = crate::Session::create(&seed.to_string(), 1., None)?;
        let live = save(&doc, false)?;
        let saved = directory_items(&note.add_to(&live, true)?)?;
        assert_eq!(saved[1].parent, Some(folder.to_string()));
        assert!(note.add_to(&[], false).is_err());
        let rescued = directory_items(&note.add_to(&[], true)?)?;
        assert_eq!(rescued[0].id, note.entry().id);
        assert_eq!(rescued[0].parent, None);
        Ok(())
    }

    #[test]
    fn cloud_checkpoint_can_be_reopened_without_a_local_writer() -> Result<()> {
        let mut server = WorkspaceReplica::new_cloud()?;
        let folder = server.create_folder(None, "课程")?;
        let id = Uuid::now_v7();
        server.create_note(Some(folder), id, "代数")?;
        let cached = merge_directory(&[], &server.snapshot()?)?;
        let version = directory_version(&cached)?;
        assert!(directory_updates(&cached, &version)?.is_empty());
        let items = directory_items(&cached)?;
        assert!(items[0].folder);
        assert_eq!(items[1].title, "代数");
        assert_eq!(items[1].parent, Some(items[0].id.clone()));
        let changed = change_directory(
            &cached,
            &serde_json::json!({"type":"rename","id":id,"title":"线性代数"}).to_string(),
        )?;
        let delta = directory_updates(&changed, &version)?;
        assert!(server.merge_client(&delta)?);
        assert!(!server.merge_client(&delta)?);
        assert_eq!(server.view().get(id).unwrap().parent_id, Some(folder));
        assert_eq!(server.view().note_title(id), Some("线性代数"));
        let other = WorkspaceReplica::new_cloud()?;
        assert!(merge_directory(&changed, &other.snapshot()?).is_err());
        Ok(())
    }

    #[test]
    fn zero_page_body_has_an_identity_and_is_editable() -> Result<()> {
        let source = NoteDoc::new()?;
        let id = source.id().to_string();
        let bytes = source.snapshot()?;
        assert!(crate::Session::download(&Uuid::now_v7().to_string(), &bytes, 1.).is_err());
        let note = crate::Session::download(&id, &bytes, 1.)?;
        assert_eq!(note.entry().pages, 0);
        let mut restored =
            crate::Session::recover(note.entry().clone(), vec![note.bytes().to_vec()])?;
        assert!(restored.edit(r#"{"type":"add"}"#, 2.)?);
        assert_eq!(restored.entry().id, id);
        assert_eq!(restored.entry().pages, 1);
        Ok(())
    }
}
