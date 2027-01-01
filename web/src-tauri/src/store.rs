mod recovery;
use note_client::{Entry, Session, hash};
use rusqlite::{Connection, OptionalExtension, params};
use sha2::{Digest, Sha256};
use std::{
    error::Error,
    fs::{self, File},
    io::{self, Read, Write},
    path::{Path, PathBuf},
};
type Result<T> = std::result::Result<T, Box<dyn Error>>;

const MAX_PDF_BYTES: usize = 200 * 1024 * 1024;
const COMPACT_EDITS: u32 = 128;
const COMPACT_BYTES: usize = 2 * 1024 * 1024;

#[derive(serde::Serialize)]
pub struct CopyResult {
    pub copied: usize,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

// Batch copies skip unreadable originals. Migration must retry them before
// marking a note indexed. Destination errors always abort the operation.
enum Source {
    Optional,
    Legacy,
}
fn transfer(source: &Path, mut output: impl Write, key: &str, mode: Source) -> io::Result<bool> {
    let file = match File::open(source) {
        Ok(file) => file,
        Err(_) if matches!(mode, Source::Optional) => return Ok(false),
        Err(error) => return Err(error),
    };
    let mut reader = file.take(MAX_PDF_BYTES as u64 + 1);
    let mut hash = Sha256::new();
    let mut buf = [0; 64 * 1024];
    loop {
        let len = match reader.read(&mut buf) {
            Ok(len) => len,
            Err(_) if matches!(mode, Source::Optional) => return Ok(false),
            Err(error) => return Err(error),
        };
        if reader.limit() == 0 {
            return Ok(false);
        }
        if len == 0 {
            return Ok(format!("{:x}", hash.finalize()) == key);
        }
        hash.update(&buf[..len]);
        output.write_all(&buf[..len])?;
    }
}

// A part belongs to one job, even when two products have identical bytes.
fn clean_export_parts(root: &Path, job: Option<&str>) {
    let Ok(entries) = fs::read_dir(root.join("exports")) else {
        return;
    };
    let now = std::time::UNIX_EPOCH
        .elapsed()
        .unwrap_or_default()
        .as_millis();
    for entry in entries.flatten() {
        let name = entry.file_name();
        let Some(name) = name.to_str().and_then(|s| s.strip_suffix(".part")) else {
            continue;
        };
        let mut parts = name.split('_');
        let owner = parts.next();
        let expiry = parts.next().and_then(|s| s.parse::<u128>().ok());
        if (job.is_some() && owner == job) || expiry.is_none_or(|e| e <= now) {
            let _ = fs::remove_file(entry.path());
        }
    }
}

pub struct Store {
    _lock: File,
    root: PathBuf,
    db: Connection,
    session: Option<Session>,
    pending: bool,
    log_bytes: usize,
    indexed_revision: u64,
    pub quota_blocked: std::collections::HashSet<String>,
}
impl Store {
    pub fn open(root: PathBuf) -> Result<Self> {
        fs::create_dir_all(&root)?;
        let lock = File::create(root.join("writer.lock"))?;
        fs2::FileExt::try_lock_exclusive(&lock)?;
        let mut db = Connection::open(root.join("notes.db"))?;
        let tx = db.transaction()?;
        let version = tx.pragma_query_value(None, "user_version", |row| row.get::<_, i64>(0))?;
        let exists = |table: &str| {
            tx.query_row(
                "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE type='table' AND name=?1)",
                [table],
                |row| row.get::<_, bool>(0),
            )
        };
        if version == 0 && exists("notes")? {
            tx.execute_batch(
                "ALTER TABLE notes ADD COLUMN assets_indexed INTEGER NOT NULL DEFAULT 0;",
            )?;
        }
        if version < 2 && exists("asset_refs")? {
            tx.execute_batch("ALTER TABLE asset_refs ADD COLUMN required INTEGER NOT NULL DEFAULT 0; UPDATE notes SET assets_indexed=0;")?;
        }
        tx.execute_batch("CREATE TABLE IF NOT EXISTS notes(id TEXT PRIMARY KEY, entry TEXT NOT NULL, pending INTEGER NOT NULL, assets_indexed INTEGER NOT NULL DEFAULT 0);
            CREATE TABLE IF NOT EXISTS recovery(id TEXT PRIMARY KEY,title TEXT NOT NULL,keep INTEGER NOT NULL);
            CREATE TABLE IF NOT EXISTS records(id TEXT, pos INTEGER, data BLOB NOT NULL, size INTEGER NOT NULL, sha TEXT NOT NULL, PRIMARY KEY(id,pos));
            CREATE TABLE IF NOT EXISTS workspace(id INTEGER PRIMARY KEY, data BLOB NOT NULL, pending INTEGER NOT NULL);
            CREATE TABLE IF NOT EXISTS initialized(id TEXT PRIMARY KEY);
            CREATE TABLE IF NOT EXISTS assets(hash TEXT PRIMARY KEY,size INTEGER NOT NULL);
            CREATE TABLE IF NOT EXISTS asset_refs(id TEXT NOT NULL,hash TEXT NOT NULL,required INTEGER NOT NULL DEFAULT 0,PRIMARY KEY(id,hash));
            CREATE TABLE IF NOT EXISTS exports(id TEXT PRIMARY KEY, record TEXT NOT NULL);
            CREATE UNIQUE INDEX IF NOT EXISTS pending_export ON exports(
                json_extract(record,'$.docId'),json_extract(record,'$.format')
            ) WHERE json_extract(record,'$.requestId') IS NOT NULL;
            CREATE TABLE IF NOT EXISTS asset_uploads(hash TEXT PRIMARY KEY,confirmed INTEGER NOT NULL DEFAULT 0,upload_id TEXT);")?;
        if version < 3 {
            tx.pragma_update(None, "user_version", 3)?;
        }
        tx.commit()?;
        clean_export_parts(&root, None);
        // The workspace writer lock excludes imports and live undo stacks.
        let mut orphans = db.prepare("SELECT hash FROM asset_uploads WHERE NOT EXISTS
            (SELECT 1 FROM notes WHERE assets_indexed=0) AND hash NOT IN (SELECT hash FROM asset_refs)")?;
        let keys = orphans
            .query_map([], |r| r.get::<_, String>(0))?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        drop(orphans);
        let mut parts = std::collections::HashMap::<String, Vec<PathBuf>>::new();
        if !keys.is_empty() {
            for entry in fs::read_dir(&root)? {
                let path = entry?.path();
                let Some((key, size)) = path
                    .file_name()
                    .and_then(|n| n.to_str())
                    .and_then(|n| n.strip_suffix(".part"))
                    .and_then(|n| n.split_once('.'))
                else {
                    continue;
                };
                if size.parse::<u64>().is_ok() {
                    parts.entry(key.to_owned()).or_default().push(path);
                }
            }
        }
        for key in keys {
            note_client::AssetHash::parse(&key)?;
            let mut files = parts.remove(&key).unwrap_or_default();
            files.push(root.join(&key));
            if files.into_iter().any(|path| {
                fs::remove_file(path).is_err_and(|e| e.kind() != io::ErrorKind::NotFound)
            }) {
                continue;
            }
            db.execute("DELETE FROM asset_uploads WHERE hash=?1", [&key])?;
        }
        Ok(Self {
            _lock: lock,
            root,
            db,
            session: None,
            pending: false,
            log_bytes: 0,
            indexed_revision: 0,
            quota_blocked: Default::default(),
        })
    }
    pub fn has_pending(&self) -> bool {
        self.pending
    }
    pub fn ensure_saved(&self) -> Result<()> {
        if self.pending {
            return Err("retry save first".into());
        }
        Ok(())
    }
    pub fn import_pdf(&mut self, body: &[u8], now: f64) -> Result<String> {
        self.ensure_saved()?;
        let end = body
            .iter()
            .position(|&b| b == b'\n')
            .ok_or("missing PDF metadata")?;
        let seed = std::str::from_utf8(&body[..end])?;
        let data = &body[end + 1..];
        let key = Self::pdf_hash(data)?;
        let session = Session::create(seed, now, Some(key.clone()))?;
        self.create(session, Some((&key, data)))
    }
    fn create(&mut self, session: Session, pdf: Option<(&str, &[u8])>) -> Result<String> {
        // Resolve the destination under the store lock before replacing the active writer.
        let directory = session.add_to(&Self::directory(&self.db)?, false)?;
        if let Some((key, data)) = pdf {
            self.publish(key, data, false)?;
        }
        self.session = Some(session);
        self.pending = true;
        self.finish(false, Some(directory))
    }
    fn index_assets(tx: &Connection, id: &str, assets: &note_client::NoteAssets) -> Result<()> {
        tx.execute("DELETE FROM asset_refs WHERE id=?1", [id])?;
        let mut link = tx.prepare("INSERT INTO asset_refs VALUES(?1,?2,?3)")?;
        let mut register = tx.prepare("INSERT OR IGNORE INTO asset_uploads(hash) VALUES(?1)")?;
        for (hash, usage) in assets {
            let key = hash.to_hex();
            link.execute(params![id, key, usage.required])?;
            register.execute([key])?;
        }
        Ok(())
    }

    // Only reindex legacy notes when their validated log is already in memory.
    fn migrate_assets(&self, note: &Session) -> Result<()> {
        let id = &note.entry().id;
        if self
            .db
            .query_row("SELECT assets_indexed FROM notes WHERE id=?1", [id], |r| {
                r.get::<_, bool>(0)
            })?
        {
            return Ok(());
        }
        let dir = self.root.join("layouts").join(id);
        if dir.try_exists()? {
            for entry in fs::read_dir(&dir)? {
                let entry = entry?;
                let key = entry.file_name();
                let Some(key) = key.to_str() else { continue };
                if note_client::AssetHash::parse(key).is_err() || !entry.file_type()?.is_file() {
                    continue;
                }
                self.db.execute(
                    "INSERT OR IGNORE INTO asset_uploads(hash) VALUES(?1)",
                    [key],
                )?;
                let target = self.root.join(key);
                if transfer(&target, io::sink(), key, Source::Optional)? {
                    fs::remove_file(entry.path())?;
                } else if transfer(&entry.path(), io::sink(), key, Source::Legacy)? {
                    fs::rename(entry.path(), target)?;
                }
            }
        }
        let tx = self.db.unchecked_transaction()?;
        Self::index_assets(&tx, id, note.assets())?;
        tx.execute("UPDATE notes SET assets_indexed=1 WHERE id=?1", [id])?;
        tx.commit()?;
        Ok(())
    }

    fn ensure_index(&self, id: &str) -> Result<()> {
        if !self
            .db
            .query_row("SELECT assets_indexed FROM notes WHERE id=?1", [id], |r| {
                r.get::<_, bool>(0)
            })?
        {
            self.load(id)?;
        }
        Ok(())
    }
    pub fn required_assets(&self, id: &str) -> Result<Vec<String>> {
        self.ensure_index(id)?;
        let mut query = self
            .db
            .prepare("SELECT hash FROM asset_refs WHERE id=?1 AND required=1 AND id NOT IN (SELECT id FROM recovery)")?;
        Ok(query
            .query_map([id], |r| r.get(0))?
            .collect::<rusqlite::Result<_>>()?)
    }
    pub fn cache_candidates(&self, id: &str) -> Result<Vec<String>> {
        let mut stmt = self
            .db
            .prepare("SELECT id FROM notes WHERE assets_indexed=0")?;
        let pending = stmt
            .query_map([], |r| r.get(0))?
            .collect::<rusqlite::Result<Vec<String>>>()?;
        for other in pending {
            self.ensure_index(&other)?;
        }
        if self.is_open(id) {
            return Err("请先关闭正在阅读的笔记".into());
        }
        let mut stmt = self.db.prepare(
            "SELECT r.hash FROM asset_refs r
            JOIN notes n ON n.id=r.id JOIN asset_uploads u ON u.hash=r.hash
            WHERE r.id=?1 AND r.id NOT IN (SELECT id FROM recovery) AND r.required=1 AND n.pending=0 AND u.confirmed=1 AND u.upload_id IS NULL
            AND r.hash NOT IN (SELECT hash FROM asset_refs WHERE id<>?1)",
        )?;
        Ok(stmt
            .query_map([id], |r| r.get(0))?
            .collect::<rusqlite::Result<Vec<String>>>()?)
    }
    pub fn clear_cache(
        &self,
        id: &str,
        available: &std::collections::HashSet<String>,
    ) -> Result<usize> {
        let mut count = 0;
        if !note_client::directory_items(&Self::directory(&self.db)?)?
            .iter()
            .any(|item| item.id == id && !item.trashed && !item.folder)
        {
            return Ok(0);
        }
        for key in self.cache_candidates(id)? {
            if available.contains(&key) {
                match fs::remove_file(self.root.join(key)) {
                    Ok(()) => count += 1,
                    Err(e) if e.kind() == io::ErrorKind::NotFound => (),
                    Err(e) => return Err(e.into()),
                }
            }
        }
        Ok(count)
    }
    pub fn required_by(&self, key: &str, active: Option<&str>) -> Result<Option<String>> {
        Ok(self.db.query_row("SELECT id FROM asset_refs WHERE hash=?1 AND required=1 AND id NOT IN (SELECT id FROM recovery) ORDER BY id=?2 DESC LIMIT 1",params![key,active],|row|row.get(0)).optional()?)
    }
    pub fn unregistered_course(&self, id: &str) -> Result<Option<String>> {
        if let Some(key) = self.entry(id)?.asset
            && !self.db.query_row(
                "SELECT EXISTS(SELECT 1 FROM assets WHERE hash=?1)",
                [&key],
                |row| row.get::<_, bool>(0),
            )?
        {
            return Ok(Some(key));
        }
        Ok(None)
    }
    pub fn upload_state(&self, id: &str, key: &str) -> Result<Option<(PathBuf, Option<String>)>> {
        let row=self.db.query_row("SELECT upload_id FROM asset_refs JOIN asset_uploads USING(hash) WHERE id=?1 AND hash=?2 AND required=1 AND id NOT IN (SELECT id FROM recovery)",params![id,key],|r|r.get(0)).optional()?;
        Ok(row.map(|upload| (self.root.join(key), upload)))
    }
    pub fn track_asset(&mut self, key: &str, confirmed: bool, upload: Option<&str>) -> Result<()> {
        if confirmed {
            self.quota_blocked.remove(key);
        }
        self.db.execute("UPDATE asset_uploads SET confirmed=?2,upload_id=?3 WHERE hash=?1 AND (confirmed!=?2 OR upload_id IS NOT ?3)",params![key,confirmed,upload])?;
        Ok(())
    }
    pub fn register_pdf(&self, key: &str, size: u64) -> Result<()> {
        self.db.execute(
            "INSERT OR REPLACE INTO assets VALUES(?1,?2)",
            params![key, size],
        )?;
        Ok(())
    }
    pub fn register_download(&mut self, key: &str, size: u64, pdf: bool) -> Result<()> {
        if pdf {
            self.register_pdf(key, size)?;
        }
        self.track_asset(key, true, None)
    }
    fn pending_assets(&self, id: &str) -> Result<Vec<String>> {
        self.ensure_index(id)?;
        let mut query = self.db.prepare(
            "SELECT hash FROM asset_refs LEFT JOIN asset_uploads USING(hash)
             WHERE id=?1 AND coalesce(confirmed,0)=0",
        )?;
        let mut pending = Vec::new();
        for row in query.query_map([id], |r| r.get::<_, String>(0))? {
            let hash = row?;
            if self.root.join(&hash).try_exists()? {
                pending.push(hash);
            }
        }
        Ok(pending)
    }
    pub fn store_layout(&self, data: &[u8]) -> Result<String> {
        let key = Self::pdf_hash(data)?;
        self.session.as_ref().ok_or("no note")?;
        self.publish(&key, data, false)?;
        Ok(key)
    }
    pub fn layout_asset(&self, key: &str) -> Result<Vec<u8>> {
        note_client::AssetHash::parse(key)?;
        let path = self.root.join(key);
        if path.metadata()?.len() > MAX_PDF_BYTES as u64 {
            return Err("PDF too large".into());
        }
        let data = fs::read(path)?;
        if Self::pdf_hash(&data)? != key {
            return Err("PDF digest mismatch".into());
        }
        Ok(data)
    }
    pub fn import_image(&self, data: &[u8], expected: Option<&str>) -> Result<String> {
        let source = note_client::ImageSource::inspect(data)?;
        let hash = source.hash.to_hex();
        if expected.is_some_and(|key| key != hash) {
            return Err("所选图片与原件不一致".into());
        }
        self.publish(&hash, data, true)?;
        Ok(serde_json::to_string(&source)?)
    }
    pub fn image(&self, key: &str, size: Option<[u32; 2]>) -> Result<Vec<u8>> {
        let hash = note_client::AssetHash::parse(key)?;
        let file = self.root.join(key);
        if file.metadata()?.len() > note_client::MAX_IMAGE_BYTES {
            return Err("image too large".into());
        }
        let bytes = fs::read(file)?;
        let source = note_client::ImageSource::inspect(&bytes)?;
        if source.hash != hash || size.is_some_and(|s| s != [source.width, source.height]) {
            return Err("image digest mismatch".into());
        }
        Ok(bytes)
    }
    pub fn restore_asset(&self, key: &str, data: &[u8]) -> Result<()> {
        if self.asset_key()? != key {
            return Err("当前笔记的 PDF 原件已改变".into());
        }
        if Self::pdf_hash(data)? != key {
            return Err("所选文件与 PDF 原件的 SHA-256 不一致".into());
        }
        self.publish(key, data, true)?;
        self.db.execute(
            "INSERT OR REPLACE INTO assets VALUES(?1,?2)",
            params![key, data.len()],
        )?;
        Ok(())
    }
    fn pdf_hash(data: &[u8]) -> Result<String> {
        if data.is_empty() {
            return Err("PDF 文件为空".into());
        }
        if data.len() > MAX_PDF_BYTES {
            return Err("PDF 超过 200 MiB 上限".into());
        }
        Ok(hash(data))
    }
    fn publish(&self, key: &str, data: &[u8], repair: bool) -> Result<()> {
        let target = self.root.join(key);
        // Repair must work even when the old file cannot be read.
        if repair
            || !target.exists()
            || target.metadata()?.len() != data.len() as u64
            || hash(&fs::read(&target)?) != key
        {
            let temp = self.root.join("import.tmp");
            let write = || -> std::io::Result<()> {
                let mut file = File::create(&temp)?;
                file.write_all(data)?;
                file.sync_all()?;
                drop(file);
                fs::rename(&temp, target)
            };
            if let Err(error) = write() {
                let _ = fs::remove_file(temp);
                return Err(error.into());
            }
        }
        Ok(())
    }
    fn size(&self, key: &str) -> Result<usize> {
        Ok(self
            .db
            .query_row("SELECT size FROM assets WHERE hash=?1", [key], |r| r.get(0))?)
    }
    fn asset_key(&self) -> Result<&str> {
        self.session
            .as_ref()
            .and_then(|s| s.entry().asset.as_deref())
            .ok_or_else(|| "no asset".into())
    }
    pub fn asset(&self, verify: bool) -> Result<Vec<u8>> {
        let key = self.asset_key()?;
        let size = self.size(key)?;
        let path = self.root.join(key);
        if !(1..=MAX_PDF_BYTES).contains(&size) || path.metadata()?.len() != size as u64 {
            return Err("PDF integrity check failed".into());
        }
        let bytes = fs::read(path)?;
        if bytes.len() != size || (verify && hash(&bytes) != key) {
            return Err("PDF integrity check failed".into());
        }
        Ok(bytes)
    }
    fn entry(&self, id: &str) -> Result<Entry> {
        let header: String =
            self.db
                .query_row("SELECT entry FROM notes WHERE id=?1", [id], |r| r.get(0))?;
        let entry: Entry = serde_json::from_str(&header)?;
        if entry.id != id {
            return Err("wrong note".into());
        }
        Ok(entry)
    }
    fn load(&self, id: &str) -> Result<(Session, usize)> {
        let entry = self.entry(id)?;
        let mut stmt = self
            .db
            .prepare("SELECT pos,data,size,sha FROM records WHERE id=?1 ORDER BY pos")?;
        let mut rows = stmt.query([id])?;
        let mut logs = vec![];
        let mut total = 0usize;
        while let Some(row) = rows.next()? {
            let data: Vec<u8> = row.get(1)?;
            if row.get::<_, usize>(0)? != logs.len()
                || row.get::<_, usize>(2)? != data.len()
                || row.get::<_, String>(3)? != hash(&data)
            {
                return Err("damaged log".into());
            }
            if !logs.is_empty() {
                total += data.len();
            }
            logs.push(data);
        }
        let note = Session::recover(entry, logs)?;
        self.migrate_assets(&note)?;
        Ok((note, total))
    }
    fn directory(db: &Connection) -> Result<Vec<u8>> {
        match db
            .query_row("SELECT data FROM workspace WHERE id=1", [], |r| {
                r.get::<_, Vec<u8>>(0)
            })
            .optional()?
        {
            Some(data) if !data.is_empty() => Ok(data),
            None if !db.query_row("SELECT EXISTS(SELECT 1 FROM notes)", [], |r| {
                r.get::<_, bool>(0)
            })? =>
            {
                Ok(vec![])
            }
            _ => Err("missing workspace".into()),
        }
    }
    pub fn have(&self) -> Result<String> {
        Ok(note_client::directory_version(&Self::directory(&self.db)?)?)
    }
    // Read both the outbound directory and cached note IDs under one store lock.
    pub fn reconcile(&mut self, remote: Option<&[u8]>) -> Result<(Option<Vec<u8>>, Vec<String>)> {
        let tx = self.db.transaction()?;
        let previous = Self::directory(&tx)?;
        let pending: bool = tx
            .query_row("SELECT pending FROM workspace WHERE id=1", [], |r| r.get(0))
            .optional()?
            .unwrap_or(false);
        let merged;
        let data = if let Some(bytes) = remote {
            merged = note_client::merge_directory(&previous, bytes)?;
            tx.execute(
                "INSERT OR REPLACE INTO workspace VALUES(1,?1,?2)",
                params![merged, pending],
            )?;
            &merged
        } else {
            &previous
        };
        let ids = Self::reconcile_cached(&tx, &previous, data)?;
        tx.commit()?;
        Ok((pending.then(|| data.clone()), ids))
    }
    pub fn confirm_directory(&self, data: &[u8]) -> Result<()> {
        self.db.execute(
            "UPDATE workspace SET pending=0 WHERE id=1 AND data=?1",
            [data],
        )?;
        Ok(())
    }
    pub fn is_open(&self, id: &str) -> bool {
        self.session.as_ref().is_some_and(|s| s.entry().id == id)
    }
    pub fn outgoing(&self, id: &str, remote: &str) -> Result<(Vec<u8>, String, bool)> {
        let have = self.entry(id)?.wire_version()?;
        let delta = if note_client::covers(remote, &have)? {
            vec![]
        } else if let Some(session) = self
            .session
            .as_ref()
            .filter(|s| !self.pending && s.entry().id == id)
        {
            session.updates(remote)?
        } else {
            self.load(id)?.0.updates(remote)?
        };
        Ok((delta, have, self.pending_sync(id)?))
    }
    fn pending_sync(&self, id: &str) -> Result<bool> {
        Ok(self.db.query_row(
            "SELECT pending OR NOT EXISTS(SELECT 1 FROM initialized WHERE id=?1) FROM notes WHERE id=?1",
            [id], |r| r.get(0),
        )?)
    }
    pub fn clear_export_parts(&self, job: &str) {
        clean_export_parts(&self.root, Some(job));
    }
    pub fn export_path(
        &self,
        job: uuid::Uuid,
        expiry: u64,
        hash: &note_client::AssetHash,
    ) -> Result<PathBuf> {
        let dir = self.root.join("exports");
        fs::create_dir_all(&dir)?;
        Ok(dir.join(format!("{job}_{expiry}_{}", hash.to_hex())))
    }
    pub fn acknowledge(&mut self, id: &str, version: &str) -> Result<()> {
        let unchanged = self.entry(id)?.wire_version()? == version;
        let tx = self.db.transaction()?;
        tx.execute("INSERT OR IGNORE INTO initialized VALUES(?1)", [id])?;
        if unchanged {
            tx.execute("UPDATE notes SET pending=0 WHERE id=?1", [id])?;
        }
        tx.commit()?;
        Ok(())
    }
    pub fn receive(&mut self, id: &str, update: &[u8], now: f64) -> Result<Option<String>> {
        // A UI merge may have waited behind a gesture while the directory caught up.
        if !self.syncable(id)? {
            return Ok(None);
        }
        let mut closed;
        let live = self.is_open(id);
        let (session, total) = if live {
            self.ensure_saved()?;
            (self.session.as_mut().unwrap(), &mut self.log_bytes)
        } else {
            closed = self.load(id)?;
            (&mut closed.0, &mut closed.1)
        };
        let changed = session.merge_with(update, now, |entry, assets| {
            let tx = self.db.transaction()?;
            let pending =
                tx.query_row("SELECT pending FROM notes WHERE id=?1", [id], |r| r.get(0))?;
            Self::insert_body(&tx, entry, update, pending)?;
            Self::index_assets(&tx, id, assets)?;
            tx.commit()?;
            Ok(())
        })?;
        if !changed {
            return Ok(None);
        }
        if live {
            self.indexed_revision = session.asset_revision();
        }
        *total += update.len();
        // Compaction is optional once the update and version are durable.
        if let Ok(true) = Self::compact(&mut self.db, session, *total) {
            *total = 0;
        }
        live.then(|| session.view()).transpose()
    }
    pub fn cached(&self, id: &str) -> Result<bool> {
        self.ensure_saved()?;
        Ok(self.db.query_row(
            "SELECT EXISTS(SELECT 1 FROM notes WHERE id=?1)",
            [id],
            |r| r.get(0),
        )?)
    }
    pub fn cache(&mut self, id: &str, snapshot: &[u8], now: f64) -> Result<()> {
        // The store lock was released during download. Another open may have won.
        if self.cached(id)? {
            return Ok(());
        }
        let note = Session::download(id, snapshot, now)?;
        let tx = self.db.transaction()?;
        if tx.query_row(
            "SELECT EXISTS(SELECT 1 FROM recovery WHERE id=?1)",
            [id],
            |r| r.get::<_, bool>(0),
        )? || !note_client::directory_items(&Self::directory(&tx)?)?
            .iter()
            .any(|item| !item.folder && item.id == id)
        {
            return Err("目录条目已移除".into());
        }
        Self::insert_body(&tx, note.entry(), note.bytes(), false)?;
        Self::index_assets(&tx, id, note.assets())?;
        tx.execute("INSERT INTO initialized VALUES(?1)", [id])?;
        tx.commit()?;
        Ok(())
    }
    pub fn copy_from(&mut self, local: &Store, ids: &[uuid::Uuid], now: f64) -> Result<CopyResult> {
        self.ensure_saved()?;
        let mut titles = note_client::directory_items(&Self::directory(&local.db)?)?
            .into_iter()
            .filter(|item| !item.folder && !item.trashed)
            .map(|item| (item.id, item.title))
            .collect::<std::collections::HashMap<_, _>>();
        for (copied, id) in ids.iter().enumerate() {
            let key = id.to_string();
            let result = titles
                .remove(&key)
                .ok_or_else(|| "本地笔记不存在".into())
                .and_then(|title| self.copy_one(local, &key, &title, now));
            if let Err(error) = result {
                return Ok(CopyResult {
                    copied,
                    error: Some(error.to_string()),
                });
            }
        }
        Ok(CopyResult {
            copied: ids.len(),
            error: None,
        })
    }
    fn copy_one(&mut self, local: &Store, id: &str, title: &str, now: f64) -> Result<()> {
        let note = local.load(id)?.0.duplicate(title, now)?;
        let mut asset_size = None;
        let keys = note.asset_keys();
        for key in &keys {
            let source = local.root.join(key);
            let target = self.root.join(key);
            if !transfer(&target, io::sink(), key, Source::Optional)? {
                if !source.is_file() {
                    continue;
                }
                let mut temp = tempfile::NamedTempFile::new_in(&self.root)?;
                if !transfer(&source, &mut temp, key, Source::Optional)? {
                    continue;
                }
                temp.as_file().sync_all()?;
                temp.persist(&target)?;
            }
            if note.entry().asset.as_ref() == Some(key) {
                asset_size = Some(target.metadata()?.len());
            }
        }
        self.insert_copy(&note, asset_size)
    }
    fn insert_copy(&mut self, note: &Session, asset_size: Option<u64>) -> Result<()> {
        let tx = self.db.transaction()?;
        Self::index_assets(&tx, &note.entry().id, note.assets())?;
        Self::insert_directory(&tx, note, asset_size, None)?;
        Self::insert_body(&tx, note.entry(), note.bytes(), true)?;
        tx.commit()?;
        Ok(())
    }
    fn insert_directory(
        tx: &Connection,
        session: &Session,
        asset_size: Option<u64>,
        prepared: Option<Vec<u8>>,
    ) -> Result<()> {
        if let (Some(key), Some(size)) = (&session.entry().asset, asset_size) {
            tx.execute(
                "INSERT OR REPLACE INTO assets VALUES(?1,?2)",
                params![key, size],
            )?;
        }
        let data = match prepared {
            Some(data) => data,
            None => session.add_to(&Self::directory(tx)?, true)?,
        };
        tx.execute("INSERT OR REPLACE INTO workspace VALUES(1,?1,1)", [data])?;
        Ok(())
    }
    fn insert_body(tx: &Connection, entry: &Entry, bytes: &[u8], pending: bool) -> Result<()> {
        tx.execute(
            "INSERT INTO records VALUES(?1,?2,?3,?4,?5)",
            params![entry.id, entry.position, bytes, bytes.len(), hash(bytes)],
        )?;
        tx.execute(
            "INSERT OR REPLACE INTO notes VALUES(?1,?2,?3,1)",
            params![entry.id, serde_json::to_string(entry)?, pending],
        )?;
        Ok(())
    }
    pub fn execute(&mut self, op: &str, arg: &str, now: f64) -> Result<String> {
        if op != "retry" {
            self.ensure_saved()?;
        }
        match op {
            "export_head" => {
                if !self.syncable(arg)? {
                    return Err("笔记已删除或不可用".into());
                }
                let item = note_client::directory_items(&Self::directory(&self.db)?)?
                    .into_iter()
                    .find(|n| n.id == arg && !n.trashed && !n.folder)
                    .ok_or("笔记已删除或不可用")?;
                return Ok(format!(
                    r#"{{"version":{},"pending":{},"title":{}}}"#,
                    self.entry(arg)?.wire_version()?,
                    self.pending_sync(arg)?,
                    serde_json::to_string(&item.title)?
                ));
            }
            "export_list" => {
                let mut query = self.db.prepare("SELECT record FROM exports")?;
                let rows = query
                    .query_map([], |row| row.get::<_, String>(0))?
                    .collect::<rusqlite::Result<Vec<_>>>()?;
                return Ok(format!("[{}]", rows.join(",")));
            }
            "export_replace" => {
                let change: serde_json::Value = serde_json::from_str(arg)?;
                let tx = self.db.transaction()?;
                if let Some(previous) = change["previous"].as_str() {
                    if tx.execute("DELETE FROM exports WHERE id=?1", [previous])? != 1 {
                        return Err("导出记录已变化，请重新打开".into());
                    }
                }
                if let Some(record) = change.get("next") {
                    let key = record
                        .get("jobId")
                        .unwrap_or(&record["requestId"])
                        .as_str()
                        .ok_or("无效的导出记录")?;
                    if tx.execute(
                        "INSERT INTO exports VALUES(?1,?2) ON CONFLICT DO NOTHING",
                        params![key, record.to_string()],
                    )? == 0
                    {
                        return Err(if record.get("requestId").is_some() {
                            "已有未确认的提交，请继续原请求"
                        } else {
                            "导出记录已变化，请重新打开"
                        }
                        .into());
                    }
                }
                tx.commit()?;
                if change.get("next").is_none()
                    && let Some(id) = change["previous"].as_str()
                {
                    self.clear_export_parts(id);
                }
                return Ok("null".into());
            }
            "pending_assets" => return Ok(serde_json::to_string(&self.pending_assets(arg)?)?),
            "list" => return self.catalog(),
            "save_recovery" => return self.save_recovery(arg, now),
            "discard_recovery" => {
                self.remove_body(arg, true)?;
                return Ok("null".into());
            }
            "directory" => {
                let tx = self.db.transaction()?;
                let data = note_client::change_directory(&Self::directory(&tx)?, arg)?;
                tx.execute("INSERT OR REPLACE INTO workspace VALUES(1,?1,1)", [data])?;
                tx.commit()?;
                return Ok("null".into());
            }
            "create" => return self.create(Session::create(arg, now, None)?, None),
            "close" => {
                self.session = None;
                self.log_bytes = 0;
                return Ok("null".into());
            }
            "open" => {
                let (session, total) = self.load(arg)?;
                self.indexed_revision = session.asset_revision();
                self.session = Some(session);
                self.log_bytes = total;
            }
            "deleted_ink" => {
                return self.session.as_ref().ok_or("open a note")?.deleted_ink(arg);
            }
            "erase_preview" => {
                return self
                    .session
                    .as_mut()
                    .ok_or("open a note")?
                    .erase_preview(arg);
            }
            "cancel_erase" => {
                return self.session.as_mut().ok_or("open a note")?.cancel_erase();
            }
            "edit" => self.pending = self.session.as_mut().ok_or("open a note")?.edit(arg, now)?,
            "retry" => (),
            _ => return Err("unknown operation".into()),
        }
        self.finish(op == "edit", None)
    }
    fn finish(&mut self, edit: bool, prepared: Option<Vec<u8>>) -> Result<String> {
        if self.pending {
            self.save(prepared).map_err(|e| format!("SAVE: {e}"))?;
            self.pending = false;
            // The edit is already durably saved; skip failed background compaction.
            let _ = self.maybe_compact();
        }
        let session = self.session.as_mut().ok_or("open a note")?;
        if edit {
            session.edit_view()
        } else {
            session.view()
        }
    }
    fn save(&mut self, prepared: Option<Vec<u8>>) -> Result<()> {
        let session = self.session.as_ref().ok_or("open a note")?;
        let entry = session.entry();
        let bytes = session.bytes();
        let tx = self.db.transaction()?;
        if entry.position == 0 {
            let size = entry
                .asset
                .as_ref()
                .map(|key| self.root.join(key).metadata().map(|m| m.len()))
                .transpose()?;
            Self::insert_directory(&tx, session, size, prepared)?;
        }
        Self::insert_body(&tx, entry, bytes, true)?;
        if entry.position == 0 || session.asset_revision() != self.indexed_revision {
            Self::index_assets(&tx, &entry.id, session.assets())?;
        }
        tx.commit()?;
        self.indexed_revision = session.asset_revision();
        self.log_bytes = if entry.position == 0 {
            0
        } else {
            self.log_bytes + bytes.len()
        };
        Ok(())
    }
    fn maybe_compact(&mut self) -> Result<()> {
        let Some(session) = self.session.as_mut() else {
            return Ok(());
        };
        if Self::compact(&mut self.db, session, self.log_bytes)? {
            self.log_bytes = 0;
        }
        Ok(())
    }
    fn compact(db: &mut Connection, session: &mut Session, total: usize) -> Result<bool> {
        let entry = session.entry().clone();
        if entry.position == 0 {
            return Ok(false);
        }
        if entry.position < COMPACT_EDITS && total < COMPACT_BYTES {
            return Ok(false);
        }
        let snap = session.snapshot()?;
        let mut compacted = entry;
        compacted.position = 0;
        let tx = db.transaction()?;
        tx.execute("DELETE FROM records WHERE id=?1", [&compacted.id])?;
        tx.execute(
            "INSERT INTO records VALUES(?1,0,?2,?3,?4)",
            params![compacted.id, snap, snap.len(), hash(&snap)],
        )?;
        tx.execute(
            "UPDATE notes SET entry=?2 WHERE id=?1",
            params![compacted.id, serde_json::to_string(&compacted)?],
        )?;
        tx.commit()?;
        session.mark_compacted();
        Ok(true)
    }
}

#[cfg(test)]
mod tests {
    use super::{Store, fs};
    use serde_json::{Value, json};

    #[test]
    fn pre_sync_and_intermediate_stores_can_save_and_reopen_notes() {
        for version in [0, 1] {
            let root = tempfile::tempdir().unwrap();
            let db = rusqlite::Connection::open(root.path().join("notes.db")).unwrap();
            db.execute_batch("CREATE TABLE notes(id TEXT PRIMARY KEY, entry TEXT NOT NULL, pending INTEGER NOT NULL);").unwrap();
            if version == 1 {
                db.execute_batch("ALTER TABLE notes ADD COLUMN assets_indexed INTEGER NOT NULL DEFAULT 0;
                    CREATE TABLE asset_refs(id TEXT NOT NULL, hash TEXT NOT NULL, PRIMARY KEY(id,hash)); PRAGMA user_version=1;").unwrap();
            }
            drop(db);
            let mut store = Store::open(root.path().into()).unwrap();
            store
                .execute("create", r#"{"title":"迁移","pages":[]}"#, 1.)
                .unwrap();
            drop(store);
            let mut store = Store::open(root.path().into()).unwrap();
            assert!(store.execute("list", "", 2.).unwrap().contains("迁移"));
        }
    }

    #[test]
    fn pending_export_survives_restart_and_is_atomically_replaced_by_job() {
        let root = tempfile::tempdir().unwrap();
        let open = || Store::open(root.path().into()).unwrap();
        let list = |store: &mut Store| -> Value {
            serde_json::from_str(&store.execute("export_list", "", 0.).unwrap()).unwrap()
        };
        let mut store = open();
        let view: Value = serde_json::from_str(
            &store
                .execute("create", r#"{"title":"课堂","pages":[]}"#, 1.)
                .unwrap(),
        )
        .unwrap();
        let id = view["entry"]["id"].as_str().unwrap();
        let head: Value =
            serde_json::from_str(&store.execute("export_head", id, 1.).unwrap()).unwrap();
        assert_eq!(head["pending"], true);
        let request = json!({"requestId":"r","docId":id,"version":head["version"],"format":"pdf","sentAt":42});
        store
            .execute("export_replace", &json!({"next":request}).to_string(), 1.)
            .unwrap();
        drop(store);
        let mut store = open();
        assert_eq!(list(&mut store), json!([request]));
        let mut duplicate = request.clone();
        duplicate["requestId"] = json!("r2");
        assert_eq!(
            store
                .execute("export_replace", &json!({"next":duplicate}).to_string(), 2.)
                .unwrap_err()
                .to_string(),
            "已有未确认的提交，请继续原请求"
        );
        let invalid = json!({"previous":"r","next":{}});
        assert!(
            store
                .execute("export_replace", &invalid.to_string(), 2.)
                .is_err()
        );
        assert_eq!(list(&mut store), json!([request]));
        let job = json!({"jobId":"j","docId":id,"format":"pdf","sentAt":42});
        store
            .execute(
                "export_replace",
                &json!({"previous":"r","next":job}).to_string(),
                2.,
            )
            .unwrap();
        drop(store);
        let mut store = open();
        assert_eq!(list(&mut store), json!([job]));
        store
            .execute("export_replace", r#"{"previous":"j"}"#, 3.)
            .unwrap();
        assert!(list(&mut store).as_array().unwrap().is_empty());
        store
            .execute(
                "directory",
                &json!({"type":"trash", "id":id, "trashed":true}).to_string(),
                4.,
            )
            .unwrap();
        assert!(store.execute("export_head", id, 4.).is_err());
    }

    #[test]
    fn copy_selected_pdf_into_account_keeps_the_source_independent() {
        let root = tempfile::tempdir().unwrap();
        let mut source = Store::open(root.path().join("local")).unwrap();
        let mut target = Store::open(root.path().join("account")).unwrap();
        source
            .execute("create", r#"{"title":"留在本地","pages":[]}"#, 1.)
            .unwrap();
        let pdf = include_bytes!("../../../docs/assets/pdf_reference.pdf");
        let seed =
            json!({"title":"选中的课件","pages":[{"bounds":[0,0,600,800],"unit":1,"rotation":0}]});
        let original: Value = serde_json::from_str(
            &source
                .import_pdf(&[seed.to_string().as_bytes(), b"\n", pdf].concat(), 2.)
                .unwrap(),
        )
        .unwrap();
        let id = original["entry"]["id"].as_str().unwrap();
        assert_eq!(
            target
                .copy_from(&source, &[id.parse().unwrap()], 3.)
                .unwrap()
                .copied,
            1
        );
        let list: Value = serde_json::from_str(&target.execute("list", "", 4.).unwrap()).unwrap();
        assert_eq!(list[1].as_array().unwrap().len(), 1);
        let copy = list[1][0]["id"].as_str().unwrap();
        assert_ne!(id, copy);
        target.execute("open", copy, 5.).unwrap();
        assert_eq!(target.asset(true).unwrap(), pdf);
        target.execute("edit", r#"{"type":"add"}"#, 6.).unwrap();
        let reopened: Value =
            serde_json::from_str(&source.execute("open", id, 7.).unwrap()).unwrap();
        assert_eq!(reopened, original);
        assert_eq!(source.asset(true).unwrap(), pdf);
    }

    #[test]
    fn a_late_download_does_not_replace_local_edits() {
        let root = tempfile::tempdir().unwrap();
        let mut host = Store::open(root.path().into()).unwrap();
        let note = note_client::Session::create(r#"{"title":"A","pages":[]}"#, 1., None).unwrap();
        let id = &note.entry().id;
        let add = json!({"type":"add","id":id,"title":"A"});
        host.execute("directory", &add.to_string(), 1.).unwrap();
        host.cache(id, note.bytes(), 2.).unwrap();
        host.execute("open", id, 3.).unwrap();
        host.execute("edit", r#"{"type":"add"}"#, 4.).unwrap();
        host.cache(id, note.bytes(), 5.).unwrap();
        let view: Value = serde_json::from_str(&host.execute("open", id, 6.).unwrap()).unwrap();
        assert_eq!(view["pages"].as_array().unwrap().len(), 2);
    }

    #[test]
    fn embedded_image_survives_restart_and_detects_damage() {
        let folder = tempfile::tempdir().unwrap();
        let host = Store::open(folder.path().into()).unwrap();
        let bytes = include_bytes!("../icons/icon.png");
        let source: Value = serde_json::from_str(&host.import_image(bytes, None).unwrap()).unwrap();
        let key = source["hash"].as_str().unwrap();
        drop(host);
        let host = Store::open(folder.path().into()).unwrap();
        assert_eq!(host.image(key, None).unwrap(), bytes);
        assert!(host.image(key, Some([1, 2])).is_err());
        std::fs::write(folder.path().join(key), b"broken").unwrap();
        assert!(host.image(key, None).is_err());
        assert!(host.import_image(bytes, Some(&"0".repeat(64))).is_err());
        assert!(host.image(key, None).is_err());
        host.import_image(bytes, Some(key)).unwrap();
        assert_eq!(host.image(key, None).unwrap(), bytes);
    }

    #[test]
    fn reopen_and_partial_batch_copy_preserve_referenced_chapter_backgrounds() {
        let folder = tempfile::tempdir().unwrap();
        let mut host = Store::open(folder.path().into()).unwrap();
        let first: Value = serde_json::from_str(
            &host
                .execute("create", r#"{"title":"A","pages":[]}"#, 1.)
                .unwrap(),
        )
        .unwrap();
        let id = first["entry"]["id"].as_str().unwrap();
        let insert = json!({"type":"markdown", "version":first["entry"]["version"],"edit":{"op":"insert","after":null,"text":"Math"}});
        let view: Value =
            serde_json::from_str(&host.execute("edit", &insert.to_string(), 2.).unwrap()).unwrap();
        let section = &view["sections"][0];
        let unused = host.store_layout(b"obsolete").unwrap();

        let hash = host.store_layout(b"current").unwrap();
        let publish = json!({"type":"markdown", "version":view["entry"]["version"],"edit":{"op":"publish","id":section["id"],"sourceHash":section["sourceHash"],"hash":hash,"count":1}});
        host.execute("edit", &publish.to_string(), 3.).unwrap();
        assert_eq!(host.pending_assets(id).unwrap(), [hash.clone()]);
        // A missing acknowledgement row cannot authorize deleting the only local file.
        host.db
            .execute("DELETE FROM asset_uploads WHERE hash=?1", [&hash])
            .unwrap();
        assert_eq!(host.pending_assets(id).unwrap(), [hash.clone()]);
        let legacy = folder.path().join("layouts").join(id);
        fs::create_dir_all(&legacy).unwrap();
        fs::rename(folder.path().join(&hash), legacy.join(&hash)).unwrap();
        fs::rename(folder.path().join(&unused), legacy.join(&unused)).unwrap();
        host.db
            .execute_batch("DELETE FROM asset_refs; UPDATE notes SET assets_indexed=0;")
            .unwrap();
        #[cfg(windows)]
        {
            use std::os::windows::fs::OpenOptionsExt;
            let _lock = fs::OpenOptions::new()
                .read(true)
                .share_mode(0)
                .open(legacy.join(&hash))
                .unwrap();
            assert!(host.pending_assets(id).is_err());
        }
        assert_eq!(host.pending_assets(id).unwrap(), [hash.clone()]);
        assert!(!legacy.join(&hash).exists());
        host.db
            .execute(
                "UPDATE asset_uploads SET confirmed=1 WHERE hash=?1",
                [&hash],
            )
            .unwrap();
        assert!(host.pending_assets(id).unwrap().is_empty());
        host.execute("open", id, 4.).unwrap();
        assert_eq!(host.layout_asset(&hash).unwrap(), b"current");
        assert_eq!(host.layout_asset(&unused).unwrap(), b"obsolete");
        let stale = folder.path().join(format!("{unused}.42.part"));
        let active = folder.path().join(format!("{hash}.42.part"));
        fs::write(&stale, b"partial").unwrap();
        fs::write(&active, b"partial").unwrap();
        drop(host);
        let host = Store::open(folder.path().into()).unwrap();
        assert!(!stale.exists());
        assert_eq!(fs::read(active).unwrap(), b"partial");
        assert!(host.layout_asset(&unused).is_err());
        assert_eq!(host.layout_asset(&hash).unwrap(), b"current");

        let mut target = Store::open(folder.path().join("account")).unwrap();
        let ids = [id.parse().unwrap(), uuid::Uuid::now_v7()];
        let batch = target.copy_from(&host, &ids, 5.).unwrap();
        assert_eq!(batch.copied, 1);
        assert!(batch.error.is_some());
        let list: Value = serde_json::from_str(&target.execute("list", "", 6.).unwrap()).unwrap();
        let copy = list[1][0]["id"].as_str().unwrap();
        assert_ne!(copy, id);
        assert_eq!(target.pending_assets(copy).unwrap(), [hash.clone()]);
        target.execute("open", copy, 7.).unwrap();
        assert_eq!(target.layout_asset(&hash).unwrap(), b"current");
    }

    #[test]
    fn markdown_only_note_reopens_without_a_pdf_or_canvas() {
        let folder = tempfile::tempdir().unwrap();
        let mut host = Store::open(folder.path().into()).unwrap();
        let seed = json!({"title":"讲义", "pages":[], "markdown":"# 积分\n$$x$$"});
        let created: Value =
            serde_json::from_str(&host.execute("create", &seed.to_string(), 1.).unwrap()).unwrap();
        let id = created["entry"]["id"].as_str().unwrap();
        drop(host);
        let mut host = Store::open(folder.path().into()).unwrap();
        let view: Value = serde_json::from_str(&host.execute("open", id, 2.).unwrap()).unwrap();
        assert!(view["entry"]["asset"].is_null());
        assert_eq!(view["pages"], json!([]));
        assert_eq!(view["sections"][0]["blocks"][1]["kind"], "mathBlock");
    }

    #[test]
    fn remote_layout_and_pending_original_commit_together() {
        let root = tempfile::tempdir().unwrap();
        let mut store = Store::open(root.path().to_owned()).unwrap();
        let seed = json!({"title":"章节", "pages":[], "markdown":"# 积分"});
        let first: Value =
            serde_json::from_str(&store.execute("create", &seed.to_string(), 1.).unwrap()).unwrap();
        let id = first["entry"]["id"].as_str().unwrap();
        let hash = store.store_layout(b"local layout").unwrap();
        let mut peer =
            note_client::Session::download(id, &store.load(id).unwrap().0.snapshot().unwrap(), 2.)
                .unwrap();
        let base = peer.entry().wire_version().unwrap();
        let view: Value = serde_json::from_str(&peer.view().unwrap()).unwrap();
        let section = &view["sections"][0];
        let publish = json!({"type":"markdown", "version":view["entry"]["version"],
            "edit":{"op":"publish", "id":section["id"], "sourceHash":section["sourceHash"], "hash":hash, "count":1}});
        peer.edit(&publish.to_string(), 3.).unwrap();
        let update = peer.updates(&base).unwrap();
        store.db.execute_batch("CREATE TRIGGER fail AFTER INSERT ON asset_uploads BEGIN SELECT RAISE(ABORT, 'upload state'); END;").unwrap();
        assert!(store.receive(id, &update, 4.).is_err());
        assert_eq!(store.entry(id).unwrap().wire_version().unwrap(), base);
        assert!(store.pending_assets(id).unwrap().is_empty());
        store.db.execute_batch("DROP TRIGGER fail").unwrap();
        store.receive(id, &update, 5.).unwrap();
        store
            .acknowledge(id, &peer.entry().wire_version().unwrap())
            .unwrap();
        drop(store);
        let mut reopened = Store::open(root.path().to_owned()).unwrap();
        assert_eq!(reopened.pending_assets(id).unwrap(), [hash]);
        assert!(reopened.receive(id, &update, 6.).unwrap().is_none());
    }

    #[test]
    fn remote_failure_keeps_the_writer_and_receive_version_until_retry() {
        let root = tempfile::tempdir().unwrap();
        let mut store = Store::open(root.path().to_owned()).unwrap();
        let first: Value = serde_json::from_str(
            &store
                .execute("create", r#"{"title":"合并","pages":[]}"#, 1.)
                .unwrap(),
        )
        .unwrap();
        let id = first["entry"]["id"].as_str().unwrap();
        let mut other =
            note_client::Session::download(id, &store.load(id).unwrap().0.snapshot().unwrap(), 2.)
                .unwrap();
        let version = other.entry().wire_version().unwrap();
        store.acknowledge(id, &version).unwrap();
        let add = json!({"type":"add","after":first["pages"][0]["id"]});
        other.edit(&add.to_string(), 3.).unwrap();
        let update = other.updates(&version).unwrap();
        store.db.execute_batch("CREATE TRIGGER fail BEFORE INSERT ON notes BEGIN SELECT RAISE(ABORT, 'remote write'); END;").unwrap();
        assert!(store.receive(id, &update, 4.).is_err());
        let live: Value = serde_json::from_str(&store.execute("retry", "", 5.).unwrap()).unwrap();
        assert_eq!(live, first);
        store.db.execute_batch("DROP TRIGGER fail").unwrap();
        drop(store);
        let mut store = Store::open(root.path().to_owned()).unwrap();
        assert_eq!(
            store.outgoing(id, &version).unwrap(),
            (vec![], version, false)
        );
        store.receive(id, &update, 6.).unwrap();
        assert!(store.receive(id, &update, 7.).unwrap().is_none());
        let result: Value = serde_json::from_str(&store.execute("open", id, 8.).unwrap()).unwrap();
        assert_eq!(result["pages"].as_array().unwrap().len(), 2);
        assert_eq!(result["undo"], false);
    }

    #[test]
    fn retry_creation_at_root_keeps_the_body_and_latest_directory() {
        let root = tempfile::tempdir().unwrap();
        let mut host = Store::open(root.path().into()).unwrap();
        host.execute("directory", r#"{"type":"folder","title":"课程"}"#, 1.)
            .unwrap();
        let list: Value = serde_json::from_str(&host.execute("list", "", 2.).unwrap()).unwrap();
        let folder = &list[1][0]["id"];
        let seed = json!({"title":"数学", "pages":[], "parent":folder, "blankPages":3});
        host.db.execute_batch("CREATE TEMP TRIGGER fail BEFORE INSERT ON records BEGIN SELECT RAISE(ABORT,'full'); END;").unwrap();
        assert!(
            host.execute("create", &seed.to_string(), 3.)
                .unwrap_err()
                .to_string()
                .contains("SAVE:")
        );
        let id = host.session.as_ref().unwrap().entry().id.clone();
        let trash = json!({"type":"trash", "id":folder, "trashed":true});
        let data =
            note_client::change_directory(&Store::directory(&host.db).unwrap(), &trash.to_string())
                .unwrap();
        host.db
            .execute("UPDATE workspace SET data=?1", [data])
            .unwrap();
        host.db.execute_batch("DROP TRIGGER fail").unwrap();
        let view: Value = serde_json::from_str(&host.execute("retry", "", 4.).unwrap()).unwrap();
        assert_eq!(view["entry"]["id"], id);
        drop(host);
        let mut host = Store::open(root.path().into()).unwrap();
        let reopened: Value =
            serde_json::from_str(&host.execute("open", &id, 6.).unwrap()).unwrap();
        assert_eq!(reopened["pages"].as_array().unwrap().len(), 3);
        let entries = note_client::directory_items(&Store::directory(&host.db).unwrap()).unwrap();
        assert!(entries.iter().any(|e| e.id == id && e.parent.is_none()));
        assert!(
            entries
                .iter()
                .any(|e| e.id == folder.as_str().unwrap() && e.trashed)
        );
    }

    #[test]
    fn folder_moves_preserve_the_cached_body_after_restart() {
        let root = tempfile::tempdir().unwrap();
        let mut host = Store::open(root.path().into()).unwrap();
        host.execute("directory", r#"{"type":"folder","title":"课程"}"#, 1.)
            .unwrap();
        let list: Value = serde_json::from_str(&host.execute("list", "", 2.).unwrap()).unwrap();
        let folder = &list[1][0]["id"];
        let seed = json!({"title":"数学", "pages":[], "parent":folder});
        let first: Value =
            serde_json::from_str(&host.execute("create", &seed.to_string(), 3.).unwrap()).unwrap();
        let list: Value = serde_json::from_str(&host.execute("list", "", 4.).unwrap()).unwrap();
        assert_eq!(list[1][1]["parent"], *folder);
        let id = first["entry"]["id"].as_str().unwrap();
        let action = json!({"type":"move", "id":id, "parent":null});
        host.execute("directory", &action.to_string(), 5.).unwrap();
        drop(host);
        let mut host = Store::open(root.path().into()).unwrap();
        let list: Value = serde_json::from_str(&host.execute("list", "", 6.).unwrap()).unwrap();
        assert_eq!(list[0].as_array().unwrap().len(), 1);
        assert!(
            list[1]
                .as_array()
                .unwrap()
                .iter()
                .any(|e| e["id"] == id && e["parent"].is_null())
        );
        let trash = json!({"type":"trash", "id":folder, "trashed":true});
        host.execute("directory", &trash.to_string(), 7.).unwrap();
        assert!(host.execute("create", &seed.to_string(), 8.).is_err());
        let opened: Value = serde_json::from_str(&host.execute("open", id, 9.).unwrap()).unwrap();
        assert_eq!(opened["entry"], first["entry"]);
    }

    #[test]
    fn desktop_reopen_keeps_the_directory_and_original_ink() {
        let folder = tempfile::tempdir().unwrap();
        let mut host = Store::open(folder.path().into()).unwrap();
        assert!(Store::open(folder.path().into()).is_err());
        let first: Value = serde_json::from_str(
            &host
                .execute("create", r#"{"title":"A","pages":[]}"#, 1.)
                .unwrap(),
        )
        .unwrap();
        let id = first["entry"]["id"].as_str().unwrap();
        let pen = json!({"type":"pen","page":first["pages"][0]["id"],"samples":[[0.1,0.2,0.2],[0.6,0.2,0.8]],"width":0.01,"color":2147483648u32});
        let drawn: Value =
            serde_json::from_str(&host.execute("edit", &pen.to_string(), 2.).unwrap()).unwrap();
        host.execute(
            "directory",
            &json!({"type":"rename","title":"B","id":id}).to_string(),
            3.,
        )
        .unwrap();
        drop(host);
        let mut host = Store::open(folder.path().into()).unwrap();
        let list: Value = serde_json::from_str(&host.execute("list", "", 4.).unwrap()).unwrap();
        assert_eq!(list[1][0]["title"], "B");
        let reopened: Value = serde_json::from_str(&host.execute("open", id, 5.).unwrap()).unwrap();
        assert_eq!(reopened["pages"][0]["ink"][0], drawn["appended"]);
        assert_eq!(reopened["pages"][0]["id"], drawn["page"]);
        assert_eq!(reopened["entry"], drawn["entry"]);
        assert_eq!(reopened["undo"], false);
    }

    #[test]
    fn invalid_pdf_page_does_not_publish_an_original() {
        let folder = tempfile::tempdir().unwrap();
        let mut host = Store::open(folder.path().into()).unwrap();
        let pdf = include_bytes!("../../../docs/assets/pdf_reference.pdf");
        let seed = json!({"title":"bad","pages":[{"bounds":[0,0,20,600],"unit":1,"rotation":0}]});
        let body = [seed.to_string().as_bytes(), b"\n", pdf].concat();
        assert!(host.import_pdf(&body, 1.).is_err());
        assert!(!folder.path().join(note_client::hash(pdf)).exists());
        assert_eq!(host.execute("list", "", 2.).unwrap(), "[[],[]]");
    }

    #[test]
    fn deleted_preview_is_read_only_after_reopen() {
        let folder = tempfile::tempdir().unwrap();
        let mut host = Store::open(folder.path().into()).unwrap();
        let note: Value = serde_json::from_str(
            &host
                .execute("create", r#"{"title":"Preview","pages":[]}"#, 1.)
                .unwrap(),
        )
        .unwrap();
        let id = note["entry"]["id"].as_str().unwrap();
        let page = note["pages"][0]["id"].as_str().unwrap();
        let pen = json!({"type":"pen","page":page,"samples":[[0.1,0.2,0.2],[0.6,0.2,0.8]],"width":0.01,"color":2147483648u32});
        host.execute("edit", &pen.to_string(), 2.).unwrap();
        let erase = json!({"type":"erase","page":page,"samples":[[0.3,0.2,0.5]],"partial":true,"radius":0.03});
        let cut: Value =
            serde_json::from_str(&host.execute("edit", &erase.to_string(), 3.).unwrap()).unwrap();
        let visible: Value = serde_json::from_str(&host.execute("open", id, 3.).unwrap()).unwrap();
        let ink = &visible["pages"][0]["ink"];
        assert_eq!(cut["changed"][0]["paths"], ink[0]["paths"]);
        assert_eq!(ink[0]["paths"].as_array().unwrap().len(), 2);
        host.execute(
            "edit",
            &json!({"type":"deletePage","page":page}).to_string(),
            4.,
        )
        .unwrap();
        drop(host);
        let mut host = Store::open(folder.path().into()).unwrap();
        let before = host.execute("open", id, 5.).unwrap();
        let preview: Value =
            serde_json::from_str(&host.execute("deleted_ink", page, 6.).unwrap()).unwrap();
        assert_eq!(&preview, ink);
        assert_eq!(host.execute("open", id, 7.).unwrap(), before);
    }

    #[test]
    fn repair_is_shared_without_changing_either_note() {
        let folder = tempfile::tempdir().unwrap();
        let mut host = Store::open(folder.path().into()).unwrap();
        let pdf = include_bytes!("../../../docs/assets/pdf_reference.pdf");
        let mut seed =
            json!({"title":"A","pages":[{"bounds":[0,0,600,800],"unit":1,"rotation":0}]});
        let body = |seed: &Value| [seed.to_string().as_bytes(), b"\n", pdf].concat();
        let first = host.import_pdf(&body(&seed), 1.).unwrap();
        seed["title"] = json!("B");
        let second = host.import_pdf(&body(&seed), 2.).unwrap();
        let key = note_client::hash(pdf);
        let before = host.execute("list", "", 3.).unwrap();
        seed["pages"][0]["bounds"] = json!([0, 0, 20, 600]);
        assert!(host.import_pdf(&body(&seed), 4.).is_err());
        assert_eq!(host.asset(true).unwrap(), pdf);
        std::fs::remove_file(folder.path().join(&key)).unwrap();
        host.restore_asset(&key, pdf).unwrap();
        drop(host);

        let mut host = Store::open(folder.path().into()).unwrap();
        assert_eq!(host.execute("list", "", 5.).unwrap(), before);
        for view in [first, second] {
            let note: Value = serde_json::from_str(&view).unwrap();
            let id = note["entry"]["id"].as_str().unwrap();
            assert_eq!(host.execute("open", id, 6.).unwrap(), view);
            assert_eq!(host.asset(true).unwrap(), pdf);
        }
    }

    #[test]
    fn missing_or_damaged_original_does_not_destroy_the_note() {
        let folder = tempfile::tempdir().unwrap();
        let mut host = Store::open(folder.path().into()).unwrap();
        let pdf = include_bytes!("../../../docs/assets/pdf_reference.pdf");
        let seed =
            json!({"title":"ref","pages":[{"bounds":[10.,20.,610.,820.],"unit":1.,"rotation":90}]});
        let body = [seed.to_string().as_bytes(), b"\n", pdf].concat();
        let view: Value = serde_json::from_str(&host.import_pdf(&body, 1.).unwrap()).unwrap();
        let asset = view["entry"]["asset"].as_str().unwrap();
        assert_eq!(view["pages"][0]["height"], 0.75);
        assert_eq!(host.asset(false).unwrap(), pdf);
        let id = view["entry"]["id"].as_str().unwrap();
        let path = folder.path().join(asset);
        let damaged = vec![0; pdf.len()];
        std::fs::write(&path, &damaged).unwrap();
        assert!(host.asset(false).is_ok());
        assert!(host.asset(true).is_err());
        let wrong = b"%PDF-1.7 wrong original";
        let foreign = note_client::hash(wrong);
        assert!(host.restore_asset(asset, wrong).is_err());
        assert!(host.restore_asset(&foreign, wrong).is_err());
        assert!(!folder.path().join(foreign).exists());
        assert_eq!(std::fs::read(&path).unwrap(), damaged);
        host.restore_asset(asset, pdf).unwrap();
        assert_eq!(host.asset(false).unwrap(), pdf);

        std::fs::write(&path, b"short").unwrap();
        assert!(host.asset(false).is_err());
        std::fs::remove_file(&path).unwrap();
        host.execute("open", id, 2.).unwrap();
        assert!(host.asset(false).is_err());
        let pen = json!({"type":"pen","page":view["pages"][0]["id"],"samples":[[0.1,0.2,0.2],[0.6,0.2,0.8]],"width":0.01,"color":2147483648u32});
        let drawn: Value =
            serde_json::from_str(&host.execute("edit", &pen.to_string(), 3.).unwrap()).unwrap();
        let before = host.execute("list", "", 4.).unwrap();
        host.restore_asset(asset, pdf).unwrap();
        assert_eq!(host.execute("list", "", 5.).unwrap(), before);
        let undone: Value =
            serde_json::from_str(&host.execute("edit", r#"{"type":"undo"}"#, 6.).unwrap()).unwrap();
        assert_eq!(undone["changed"][0]["id"], drawn["appended"]["id"]);
        assert_eq!(undone["changed"][0]["paths"], json!([]));
        assert_eq!(undone["redo"], true);
        host.execute("edit", r#"{"type":"redo"}"#, 7.).unwrap();
        drop(host);

        let mut host = Store::open(folder.path().into()).unwrap();
        let reopened: Value = serde_json::from_str(&host.execute("open", id, 8.).unwrap()).unwrap();
        assert_eq!(reopened["pages"][0]["ink"][0], drawn["appended"]);
        assert_eq!(host.asset(false).unwrap(), pdf);
    }

    #[test]
    fn a_large_checkpoint_does_not_force_compaction_on_every_small_edit() {
        let folder = tempfile::tempdir().unwrap();
        let mut host = Store::open(folder.path().into()).unwrap();
        let note: Value = serde_json::from_str(
            &host
                .execute("create", r#"{"title":"Large","pages":[]}"#, 1.)
                .unwrap(),
        )
        .unwrap();
        let id = note["entry"]["id"].as_str().unwrap();
        let mut seed = 42u32;
        let mut sample = || {
            seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
            seed as f32 / u32::MAX as f32
        };
        let samples: Vec<_> = (0..200_000)
            .map(|_| [sample(), sample(), sample()])
            .collect();
        let pen = json!({"type":"pen","page":note["pages"][0]["id"],"samples":samples,"width":0.004,"color":0xff305cb8u32});
        let large: Value =
            serde_json::from_str(&host.execute("edit", &pen.to_string(), 2.).unwrap()).unwrap();
        assert_eq!(large["entry"]["position"], 0);
        let add = r#"{"type":"add"}"#;
        let first: Value = serde_json::from_str(&host.execute("edit", add, 3.).unwrap()).unwrap();
        assert_eq!(first["entry"]["position"], 1);
        host.execute("open", id, 4.).unwrap();
        let next: Value = serde_json::from_str(&host.execute("edit", add, 5.).unwrap()).unwrap();
        assert_eq!(next["entry"]["position"], 2);
        assert_eq!(next["entry"]["pages"], 3);
    }

    #[test]
    fn compaction_failure_rolls_back_and_subsequent_compaction_preserves_ink() {
        let folder = tempfile::tempdir().unwrap();
        let mut host = Store::open(folder.path().into()).unwrap();
        let first: Value = serde_json::from_str(
            &host
                .execute("create", r#"{"title":"Compact","pages":[]}"#, 1.)
                .unwrap(),
        )
        .unwrap();
        let id = first["entry"]["id"].as_str().unwrap().to_owned();
        let page = first["pages"][0]["id"].as_str().unwrap().to_owned();

        use std::sync::{
            Arc,
            atomic::{AtomicBool, Ordering},
        };
        let hit = Arc::new(AtomicBool::new(false));
        let flag = hit.clone();
        host.db
            .create_scalar_function(
                "mark_fault",
                0,
                rusqlite::functions::FunctionFlags::SQLITE_UTF8,
                move |_| {
                    flag.store(true, Ordering::Relaxed);
                    Ok(0)
                },
            )
            .unwrap();
        // Inject a failure only when compaction attempts to replace the incremental log.
        host.db
            .execute_batch(
                "CREATE TRIGGER fail_compact BEFORE UPDATE ON notes
                 WHEN json_extract(NEW.entry, '$.position') = 0
                   AND EXISTS (SELECT 1 FROM records WHERE id = NEW.id AND pos = 0)
                 BEGIN SELECT mark_fault(); SELECT RAISE(ABORT, 'fail_compact_writer'); END;",
            )
            .unwrap();
        let mut committed = Vec::new();
        for i in 1..=512usize {
            let y = 0.05 + ((i % 160) as f64) * 0.005;
            let pen = json!({
                "type": "pen",
                "page": page,
                "samples": [[0.1, y, 0.5], [0.5, y, 0.5]],
                "width": 0.004,
                "color": 0xff305cb8u32
            });
            // Even when background compaction fails, the committed edit itself must succeed.
            let view: Value = serde_json::from_str(
                &host
                    .execute("edit", &pen.to_string(), i as f64 + 1.)
                    .unwrap(),
            )
            .unwrap();
            committed.push(view["appended"].clone());
            if hit.load(Ordering::Relaxed) {
                break;
            }
        }
        assert!(hit.load(Ordering::Relaxed));
        host.db.execute_batch("DROP TRIGGER fail_compact;").unwrap();
        drop(host);

        // Reopening after a failed compaction must recover every committed stroke intact.
        let mut host = Store::open(folder.path().into()).unwrap();
        let recovered: Value =
            serde_json::from_str(&host.execute("open", &id, 600.).unwrap()).unwrap();
        assert_eq!(recovered["pages"][0]["ink"].as_array().unwrap(), &committed);

        // One more edit triggers compaction cleanly and preserves all strokes across reopen.
        let pen = json!({
            "type": "pen",
            "page": page,
            "samples": [[0.2, 0.9, 0.5], [0.6, 0.9, 0.5]],
            "width": 0.004,
            "color": 0xff305cb8u32
        });
        let last: Value =
            serde_json::from_str(&host.execute("edit", &pen.to_string(), 601.).unwrap()).unwrap();
        committed.push(last["appended"].clone());
        assert_eq!(last["entry"]["position"], 0);
        drop(host);

        let mut host = Store::open(folder.path().into()).unwrap();
        let reopened: Value =
            serde_json::from_str(&host.execute("open", &id, 602.).unwrap()).unwrap();
        assert_eq!(reopened["pages"][0]["ink"].as_array().unwrap(), &committed);
    }
}
