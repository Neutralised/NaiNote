//! Local root-level notes in the schema-v1 workspace. No remote import or purge yet.
use crate::{Error, Result, Uuid, VersionVector, schema};
use loro::{ExportMode, LoroDoc, LoroMap, LoroValue};
use std::collections::HashSet;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WorkspaceEntry {
    pub doc_id: Uuid,
    pub name: String,
    pub trashed: bool,
}

pub struct WorkspaceDoc {
    doc: LoroDoc,
    entries: Vec<WorkspaceEntry>,
}

impl WorkspaceDoc {
    pub fn new() -> Result<Self> {
        let doc = LoroDoc::new();
        doc.get_map("meta")
            .insert("schemaVersion", schema::SCHEMA_VERSION)?;
        doc.get_tree("entries");
        doc.commit();
        Ok(Self {
            doc,
            entries: Vec::new(),
        })
    }

    /// Only for the same local storage, under its exclusive transaction.
    pub fn recover(snapshot: &[u8], peer: u64, next: i32) -> Result<Self> {
        let doc = LoroDoc::new();
        crate::document::import(&doc, snapshot)?;
        let meta = doc.get_map("meta").get_value();
        schema::exact_fields(&meta, &["schemaVersion"], "workspace meta")?;
        let version = schema::integer(&meta["schemaVersion"])?;
        if version != schema::SCHEMA_VERSION {
            return Err(Error::UnsupportedSchema(version));
        }
        if peer == u64::MAX || next <= 0 || doc.oplog_vv().get(&peer) != Some(&next) {
            return Err(Error::Invalid("workspace writer"));
        }
        doc.set_peer_id(peer)?;
        let entries = Self::parse_entries(&doc)?;
        Ok(Self { doc, entries })
    }

    pub fn snapshot(&self) -> Result<Vec<u8>> {
        Ok(self.doc.export(ExportMode::Snapshot)?)
    }
    pub fn version(&self) -> VersionVector {
        self.doc.oplog_vv()
    }
    pub fn writer(&self) -> (u64, i32) {
        let peer = self.doc.peer_id();
        (peer, self.version().get(&peer).copied().unwrap_or(0))
    }

    pub fn entries(&self) -> &[WorkspaceEntry] {
        &self.entries
    }

    pub fn entry(&self, id: Uuid) -> Option<&WorkspaceEntry> {
        self.entries.iter().find(|entry| entry.doc_id == id)
    }

    fn parse_entries(doc: &LoroDoc) -> Result<Vec<WorkspaceEntry>> {
        let tree = doc.get_tree("entries");
        let roots = tree.roots();
        if roots.len() != tree.nodes().len() {
            return Err(Error::UnsupportedFeature("nested workspace"));
        }
        let mut ids = HashSet::new();
        roots
            .into_iter()
            .map(|node| {
                let map = tree.get_meta(node)?;
                let fields = map.get_value();
                if fields["kind"].as_string().map(|s| s.as_str()) != Some("note") {
                    return Err(Error::UnsupportedFeature("workspace entry"));
                }
                schema::exact_fields(
                    &fields,
                    &["kind", "docId", "name", "trashed"],
                    "workspace entry",
                )?;
                let doc_id = schema::id(&map, "docId")?;
                if !ids.insert(doc_id) {
                    return Err(Error::Invalid("duplicate note"));
                }
                let name = Self::parse_title(schema::string(&fields["name"])?)?.to_owned();
                let LoroValue::Bool(trashed) = fields["trashed"] else {
                    return Err(Error::Invalid("trashed"));
                };
                Ok(WorkspaceEntry {
                    doc_id,
                    name,
                    trashed,
                })
            })
            .collect()
    }

    fn find(&self, id: Uuid) -> Result<Option<LoroMap>> {
        let tree = self.doc.get_tree("entries");
        for node in tree.roots() {
            let map = tree.get_meta(node)?;
            if schema::id(&map, "docId")? == id {
                return Ok(Some(map));
            }
        }
        Ok(None)
    }

    pub fn parse_title(value: &str) -> Result<&str> {
        let name = value.trim();
        if name.is_empty() {
            return Err(Error::Invalid("empty note name"));
        }
        if name.chars().nth(255).is_some()
            || value
                .chars()
                .any(|c| c.is_control() || matches!(c, '\u{2028}' | '\u{2029}'))
        {
            return Err(Error::Invalid("note name"));
        }
        Ok(name)
    }

    fn edit(&mut self, action: impl FnOnce(&LoroDoc) -> Result<()>) -> Result<()> {
        let before = self.doc.oplog_frontiers();
        let result = action(&self.doc);
        self.doc.commit();
        if result.is_err() && self.doc.oplog_frontiers() != before {
            let restored = self.doc.fork_at(&before)?;
            restored.set_peer_id(self.doc.peer_id())?;
            self.doc = restored;
        }
        result
    }

    pub fn add_note(&mut self, id: Uuid, name: &str) -> Result<WorkspaceEntry> {
        schema::require_v7(id)?;
        let name = Self::parse_title(name)?;
        if self.entry(id).is_some() {
            return Err(Error::Invalid("duplicate note"));
        }
        self.edit(|doc| {
            let tree = doc.get_tree("entries");
            let map = tree.get_meta(tree.create(None)?)?;
            map.insert("kind", "note")?;
            map.insert("docId", id.to_string())?;
            map.insert("name", name)?;
            map.insert("trashed", false)?;
            Ok(())
        })?;
        let entry = WorkspaceEntry {
            doc_id: id,
            name: name.to_owned(),
            trashed: false,
        };
        self.entries.push(entry.clone());
        Ok(entry)
    }

    pub fn rename(&mut self, id: Uuid, name: &str) -> Result<()> {
        let name = Self::parse_title(name)?;
        let pos = self
            .entries
            .iter()
            .position(|entry| entry.doc_id == id)
            .ok_or(Error::Invalid("missing note"))?;
        let map = self.find(id)?.ok_or(Error::Invalid("missing note"))?;
        self.edit(|_| Ok(map.insert("name", name)?))?;
        self.entries[pos].name = name.to_owned();
        Ok(())
    }

    pub fn set_trashed(&mut self, id: Uuid, trashed: bool) -> Result<()> {
        let pos = self
            .entries
            .iter()
            .position(|entry| entry.doc_id == id)
            .ok_or(Error::Invalid("missing note"))?;
        let map = self.find(id)?.ok_or(Error::Invalid("missing note"))?;
        self.edit(|_| Ok(map.insert("trashed", trashed)?))?;
        self.entries[pos].trashed = trashed;
        Ok(())
    }
}
