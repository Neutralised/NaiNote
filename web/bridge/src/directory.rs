//! The directory is always read and updated under the host's workspace transaction.
use crate::{Result, hash};
use serde::{Deserialize, Serialize};
use shared_core::{VersionVector, WorkspaceDoc, parse_id};

#[derive(Serialize, Deserialize)]
struct Header {
    peer: u64,
    next: i32,
    version: Vec<u8>,
    size: usize,
    sha: String,
}
#[derive(Deserialize)]
#[serde(tag = "type", rename_all = "camelCase")]
enum Change {
    Add { id: String, title: String },
    Rename { id: String, title: String },
    Trash { id: String, trashed: bool },
}
#[derive(Serialize)]
struct Item {
    id: String,
    title: String,
    trashed: bool,
}

// Keep large Loro payloads binary and never round a u64 through JS numbers.
fn load(data: &[u8]) -> Result<WorkspaceDoc> {
    if data.is_empty() {
        return Ok(WorkspaceDoc::new()?);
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
    let doc = WorkspaceDoc::recover(bytes, header.peer, header.next)?;
    if VersionVector::decode(&header.version)? != doc.version() {
        return Err("workspace version mismatch".into());
    }
    Ok(doc)
}

#[cfg_attr(target_arch = "wasm32", wasm_bindgen::prelude::wasm_bindgen)]
pub fn directory(data: &[u8]) -> std::result::Result<String, String> {
    let doc = load(data).map_err(|e| e.to_string())?;
    let items = doc
        .entries()
        .map_err(|e| e.to_string())?
        .into_iter()
        .map(|n| Item {
            id: n.doc_id.to_string(),
            title: n.name,
            trashed: n.trashed,
        })
        .collect::<Vec<_>>();
    serde_json::to_string(&items).map_err(|e| e.to_string())
}
#[cfg_attr(target_arch = "wasm32", wasm_bindgen::prelude::wasm_bindgen)]
pub fn change_directory(data: &[u8], change: &str) -> std::result::Result<Vec<u8>, String> {
    update(data, change).map_err(|e| e.to_string())
}
fn update(data: &[u8], change: &str) -> Result<Vec<u8>> {
    let mut doc = load(data)?;
    match serde_json::from_str(change)? {
        Change::Add { id, title } => doc.add_note(parse_id(&id)?, &title)?,
        Change::Rename { id, title } => doc.rename(parse_id(&id)?, &title)?,
        Change::Trash { id, trashed } => doc.set_trashed(parse_id(&id)?, trashed)?,
    }
    let snapshot = doc.snapshot()?;
    let (peer, next) = doc.writer();
    let mut bytes = serde_json::to_vec(&Header {
        peer,
        next,
        version: doc.version().encode(),
        size: snapshot.len(),
        sha: hash(&snapshot),
    })?;
    bytes.push(b'\n');
    bytes.extend(snapshot);
    Ok(bytes)
}
