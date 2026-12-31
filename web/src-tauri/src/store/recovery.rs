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
        let mut ids = Vec::new();
        if cached.is_empty() {
            return Ok(ids);
        }
        for item in note_client::directory_items(data)? {
            if !item.folder && cached.remove(&item.id) {
                ids.push(item.id);
            }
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

    pub fn unchecked_deletions(&self) -> Result<Vec<String>> {
        let mut stmt = self.db.prepare("SELECT id FROM recovery WHERE keep=0")?;
        Ok(stmt
            .query_map([], |row| row.get(0))?
            .collect::<rusqlite::Result<_>>()?)
    }

    pub fn verify_purge(&mut self, id: &str, final_version: &str) -> Result<()> {
        let keep = self
            .db
            .query_row(
                "SELECT coalesce(keep,0) FROM notes LEFT JOIN recovery USING(id) WHERE id=?1",
                [id],
                |r| r.get::<_, bool>(0),
            )
            .optional()?;
        if keep != Some(false) {
            return Ok(());
        }
        let covered = note_client::covers(final_version, &self.entry(id)?.wire_version()?)?;
        let keep = !covered || self.is_open(id) || !self.pending_assets(id)?.is_empty();
        let live = note_client::directory_items(&Self::directory(&self.db)?)?
            .into_iter()
            .find(|item| item.id == id);
        if let Some(item) = live {
            // A 410 can race ahead of the directory notification.
            self.db.execute(
                "INSERT OR REPLACE INTO recovery VALUES(?1,?2,?3)",
                params![id, item.title, keep],
            )?;
        } else if keep {
            self.db
                .execute("UPDATE recovery SET keep=1 WHERE id=?1", [id])?;
        } else {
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

    pub(super) fn directory_snapshot(&self) -> Result<String> {
        let data: Vec<u8> = self.db.query_row(
            "SELECT data FROM workspace WHERE id=1 AND pending=0",
            [],
            |row| row.get(0),
        )?;
        Ok(format!(
            r#"{{"version":{},"items":{}}}"#,
            note_client::directory_version(&data)?,
            note_client::directory(&data)?
        ))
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
        if tx.execute(
            "DELETE FROM recovery WHERE id=?1 AND keep=?2",
            params![id, retained],
        )? != 1
        {
            return Err("恢复副本不存在".into());
        }
        tx.execute("DELETE FROM initialized WHERE id=?1", [id])?;
        tx.execute("DELETE FROM records WHERE id=?1", [id])?;
        tx.execute("DELETE FROM asset_refs WHERE id=?1", [id])?;
        tx.execute("DELETE FROM notes WHERE id=?1", [id])?;
        tx.commit()?;
        Ok(())
    }
}
