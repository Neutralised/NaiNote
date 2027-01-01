use super::*;
use std::collections::{HashMap, HashSet};

impl Store {
    // Record the title in the same commit that loses the live projection.
    // Only an authenticated DOC_PURGED with a valid final version can remove a body.
    pub(super) fn reconcile_cached(
        tx: &Connection,
        previous: &[u8],
        data: &[u8],
    ) -> Result<Vec<String>> {
        let mut cached = tx
            .prepare("SELECT id FROM notes WHERE id NOT IN (SELECT id FROM recovery)")?
            .query_map([], |row| row.get(0))?
            .collect::<rusqlite::Result<HashSet<String>>>()?;
        // A 410 can hide a directory item even when its body was never downloaded
        // or the user discarded it offline. Only the directory can retire that marker.
        let mut without_body = tx
            .prepare("SELECT id FROM recovery WHERE keep=0 AND id NOT IN (SELECT id FROM notes)")?
            .query_map([], |row| row.get(0))?
            .collect::<rusqlite::Result<HashSet<String>>>()?;
        let mut ids = Vec::new();
        if cached.is_empty() && without_body.is_empty() {
            return Ok(ids);
        }
        for item in note_client::directory_items(data)? {
            without_body.remove(&item.id);
            if !item.folder && cached.remove(&item.id) {
                ids.push(item.id);
            }
        }
        for id in without_body {
            tx.execute("DELETE FROM recovery WHERE id=?1", [id])?;
        }
        if !cached.is_empty() {
            let titles: HashMap<_, _> = note_client::directory_items(previous)?
                .into_iter()
                .map(|item| (item.id, item.title))
                .collect();
            for id in cached {
                let title = titles.get(&id).map(String::as_str).unwrap_or("恢复的笔记");
                tx.execute("INSERT INTO recovery VALUES(?1,?2,0)", params![id, title])?;
            }
        }
        Ok(ids)
    }

    pub fn syncable(&self, id: &str) -> Result<bool> {
        Ok(self.db.query_row(
            "SELECT EXISTS(SELECT 1 FROM notes WHERE id=?1 AND id NOT IN (SELECT id FROM recovery))",
            [id], |row| row.get(0),
        )?)
    }

    pub fn unchecked_deletions(&self) -> Result<Vec<String>> {
        let mut stmt = self
            .db
            .prepare("SELECT id FROM recovery JOIN notes USING(id) WHERE keep=0")?;
        Ok(stmt
            .query_map([], |row| row.get(0))?
            .collect::<rusqlite::Result<_>>()?)
    }

    pub fn verify_purge(&mut self, id: &str, final_version: &str) -> Result<()> {
        let retained = self
            .db
            .query_row(
                "SELECT coalesce(keep,0) FROM notes LEFT JOIN recovery USING(id) WHERE id=?1",
                [id],
                |r| r.get::<_, bool>(0),
            )
            .optional()?;
        let keep = match retained {
            Some(true) => return Ok(()),
            Some(false) => {
                let covered = note_client::covers(final_version, &self.entry(id)?.wire_version()?)?;
                !covered || self.is_open(id) || !self.pending_assets(id)?.is_empty()
            }
            None => {
                note_client::covers(final_version, "{}")?;
                false
            }
        };
        let live = note_client::directory_items(&Self::directory(&self.db)?)?
            .into_iter()
            .find(|item| item.id == id);
        if keep || live.is_some() {
            // Upgrades may have an orphaned body with no recovery row or title yet.
            let title = live
                .map(|item| item.title)
                .unwrap_or_else(|| "恢复的笔记".into());
            self.db.execute(
                "INSERT INTO recovery VALUES(?1,?2,?3) ON CONFLICT(id) DO UPDATE SET keep=excluded.keep",
                params![id, title, keep],
            )?;
        } else if retained.is_some() {
            self.remove_body(id, false)?;
        }
        Ok(())
    }

    pub(super) fn catalog(&self) -> Result<String> {
        let mut stmt = self.db.prepare("SELECT entry FROM notes")?;
        let entries = stmt
            .query_map([], |r| r.get::<_, String>(0))?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        let mut items = Vec::new();
        let mut stmt = self.db.prepare("SELECT id,title,keep FROM recovery")?;
        let mut removed = HashSet::new();
        let mut rows = stmt.query([])?;
        while let Some(row) = rows.next()? {
            let id = row.get::<_, String>(0)?;
            if row.get::<_, bool>(2)? {
                items.push(serde_json::json!({
                    "id": id,
                    "title": row.get::<_, String>(1)?,
                    "parent": null,
                    "folder": false,
                    "trashed": true,
                    "recovery": true
                }));
            }
            removed.insert(id);
        }
        for item in note_client::directory_items(&Self::directory(&self.db)?)? {
            if !removed.contains(&item.id) {
                items.push(serde_json::to_value(item)?);
            }
        }
        Ok(format!(
            "[[{}],{}]",
            entries.join(","),
            serde_json::to_string(&items)?
        ))
    }

    pub fn purge_preview(&self, target: uuid::Uuid) -> Result<Option<note_client::PurgePreview>> {
        let data: Vec<u8> = self.db.query_row(
            "SELECT data FROM workspace WHERE id=1 AND pending=0",
            [],
            |row| row.get(0),
        )?;
        note_client::prepare_purge(&data, target)
    }

    pub(super) fn save_recovery(&mut self, id: &str, now: f64) -> Result<String> {
        let title: String = self.db.query_row(
            "SELECT title FROM recovery WHERE id=?1 AND keep=1",
            [id],
            |row| row.get(0),
        )?;
        let copy = self.load(id)?.0.duplicate(&title, now)?;
        self.insert_copy(&copy, None)?;
        Ok(serde_json::to_string(&copy.entry().id)?)
    }

    pub(super) fn remove_body(&mut self, id: &str, retained: bool) -> Result<()> {
        if self.is_open(id) {
            return Err("请先关闭正在阅读的笔记".into());
        }
        let tx = self.db.transaction()?;
        let kept = tx
            .query_row("SELECT keep FROM recovery WHERE id=?1", [id], |row| {
                row.get::<_, bool>(0)
            })
            .optional()?;
        if kept.unwrap_or(false) != retained {
            return Err("恢复副本不存在".into());
        }
        if retained
            && note_client::directory_items(&Self::directory(&tx)?)?
                .iter()
                .any(|item| item.id == id)
        {
            tx.execute("UPDATE recovery SET keep=0,title='' WHERE id=?1", [id])?;
        } else {
            tx.execute("DELETE FROM recovery WHERE id=?1", [id])?;
        }
        tx.execute("DELETE FROM initialized WHERE id=?1", [id])?;
        tx.execute("DELETE FROM records WHERE id=?1", [id])?;
        tx.execute("DELETE FROM asset_refs WHERE id=?1", [id])?;
        tx.execute("DELETE FROM notes WHERE id=?1", [id])?;
        tx.commit()?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::Value;

    #[test]
    fn offline_discard_hides_a_stale_directory_even_after_restart() -> Result<()> {
        let root = tempfile::tempdir()?;
        let mut store = Store::open(root.path().into())?;
        let note: Value = serde_json::from_str(&store.execute(
            "create",
            r#"{"title":"习题","pages":[]}"#,
            1.,
        )?)?;
        let id = note["entry"]["id"].as_str().unwrap();
        let snapshot = store.load(id)?.0.snapshot()?;
        store.verify_purge(id, &store.entry(id)?.wire_version()?)?;
        assert!(store.execute("export_head", id, 2.).is_err());
        store.execute("close", "", 2.)?;
        store.execute("discard_recovery", id, 3.)?;
        assert!(!store.cached(id)?);
        let list: Value = serde_json::from_str(&store.execute("list", "", 4.)?)?;
        assert_eq!(list, serde_json::json!([[], []]));
        drop(store);

        let mut store = Store::open(root.path().into())?;
        assert!(store.reconcile(None)?.1.is_empty());
        assert!(store.unchecked_deletions()?.is_empty());
        assert!(store.cache(id, &snapshot, 5.).is_err());
        assert!(store.execute("discard_recovery", id, 6.).is_err());
        let list: Value = serde_json::from_str(&store.execute("list", "", 7.)?)?;
        assert_eq!(list, serde_json::json!([[], []]));
        Ok(())
    }

    #[test]
    fn v2_orphans_require_a_final_version_and_reject_late_updates() -> Result<()> {
        let root = tempfile::tempdir()?;
        let mut store = Store::open(root.path().into())?;
        store.execute("directory", r#"{"type":"folder","title":"课程"}"#, 1.)?;
        let directory = Store::directory(&store.db)?;
        let clean: Value = serde_json::from_str(&store.execute(
            "create",
            r#"{"title":"同步","pages":[]}"#,
            1.,
        )?)?;
        let clean = clean["entry"]["id"].as_str().unwrap();
        let final_version = store.entry(clean)?.wire_version()?;
        let draft: Value = serde_json::from_str(&store.execute(
            "create",
            r#"{"title":"草稿","pages":[]}"#,
            1.,
        )?)?;
        let id = draft["entry"]["id"].as_str().unwrap();
        let mut remote = Session::download(id, &store.load(id)?.0.snapshot()?, 2.)?;
        let base = remote.entry().wire_version()?;
        remote.edit(r#"{"type":"add"}"#, 3.)?;
        let late = remote.updates(&base)?;
        // Before v3 a directory pull could remove a note without recording its title.
        store
            .db
            .execute("UPDATE workspace SET data=?1", [directory])?;
        store
            .db
            .execute_batch("DROP TABLE recovery; PRAGMA user_version=2;")?;
        drop(store);

        let mut store = Store::open(root.path().into())?;
        let version: i64 = store
            .db
            .pragma_query_value(None, "user_version", |row| row.get(0))?;
        assert_eq!(version, 3);
        assert!(store.verify_purge(clean, "null").is_err());
        assert!(store.cached(clean)?);
        assert!(store.execute("discard_recovery", clean, 4.).is_err());
        store.verify_purge(clean, &final_version)?;
        assert!(!store.cached(clean)?);
        store.verify_purge(id, "{}")?;
        drop(store);

        let mut store = Store::open(root.path().into())?;
        let list: Value = serde_json::from_str(&store.execute("list", "", 5.)?)?;
        assert!(
            list[1]
                .as_array()
                .unwrap()
                .iter()
                .any(|item| item["id"] == id
                    && item["recovery"] == true
                    && item["title"] == "恢复的笔记")
        );
        store.execute("open", id, 6.)?;
        assert!(store.receive(id, &late, 7.)?.is_none());
        let copy: String = serde_json::from_str(&store.execute("save_recovery", id, 8.)?)?;
        assert_ne!(copy, id);
        store.execute("close", "", 9.)?;
        store.execute("discard_recovery", id, 9.)?;
        let saved: Value = serde_json::from_str(&store.execute("open", &copy, 10.)?)?;
        assert_eq!(saved["pages"].as_array().unwrap().len(), 1);
        Ok(())
    }
}
