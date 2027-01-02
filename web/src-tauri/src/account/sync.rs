mod assets;
mod exports;
use super::{Accounts, STALE, Store};
use crate::store::CopyResult;
use futures_util::{SinkExt, StreamExt};
use note_client::{ContentDigest, covers, directory_updates, directory_version};
use reqwest::{RequestBuilder, Response, StatusCode};
use serde_json::{Value, json};
use tokio_tungstenite::{connect_async, tungstenite::Message};
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

#[derive(serde::Deserialize, PartialEq)]
#[serde(rename_all = "lowercase")]
pub enum AssetMode {
    Background,
    Open,
    Manual,
    Repair(std::collections::HashSet<String>),
}

#[derive(serde::Serialize, PartialEq, Debug)]
#[serde(rename_all = "lowercase")]
pub enum NoteSync {
    Synced,
    Updated,
    Merge,
    Purged,
}

const PURGED: &str = "DOC_PURGED";
const UNAVAILABLE: &str = "正文尚未下载，请检查网络和登录状态后重试";
const UNAUTHORIZED: &str = "REPLICA_UNAUTHORIZED";
const NETWORK: &str = "同步请求失败，请稍后重试";

// HTTP never holds the store lock. Every completion is scoped to the same instance.
struct Remote<'a> {
    host: &'a Accounts,
    instance: Uuid,
    token: String,
    tasks: CancellationToken,
}
impl Remote<'_> {
    fn get(&self, path: &str) -> RequestBuilder {
        self.host
            .client
            .get(format!("{}/api/v1/{path}", self.host.origin))
            .bearer_auth(&self.token)
    }
    fn post(&self, path: &str) -> RequestBuilder {
        self.host
            .client
            .post(format!("{}/api/v1/{path}", self.host.origin))
            .bearer_auth(&self.token)
    }
    async fn send(&self, request: RequestBuilder, failure: &str) -> Result<Response, String> {
        let response = request.send().await.map_err(|_| failure)?;
        if response.status() == StatusCode::UNAUTHORIZED {
            let mut guard = self.host.active.lock().unwrap();
            let owner = guard
                .as_mut()
                .filter(|a| a.instance == self.instance)
                .ok_or(STALE)?;
            if owner.access.as_ref() == Some(&self.token) {
                owner.access = None;
            }
            // The account controller owns the renewal timer and bounded retry.
            return Err(UNAUTHORIZED.into());
        }
        Ok(response)
    }
    // Only a replica endpoint can report a permanent deletion. Bind it to the
    // requested document rather than deriving a store key from the response URL.
    async fn replica(
        &self,
        path: &str,
        request: RequestBuilder,
        failure: &str,
    ) -> Result<Response, String> {
        let response = self.send(request, failure).await?;
        if response.status() == StatusCode::GONE
            && let Some(id) = path.strip_prefix("docs/")
        {
            let body: Value = response.json().await.map_err(|_| NETWORK)?;
            if body["code"] != "DOC_PURGED" {
                return Err(failure.into());
            }
            let version = body["finalVersion"].to_string();
            self.host
                .with_store(self.instance, |s| s.verify_purge(id, &version))?;
            return Err(PURGED.into());
        }
        Ok(response)
    }
    async fn binary(response: Response, failure: &str) -> Result<Vec<u8>, String> {
        if response.status() != StatusCode::OK {
            return Err(failure.into());
        }
        let digest = response
            .headers()
            .get("content-digest")
            .and_then(|h| h.to_str().ok())
            .ok_or("缺少下载摘要")?
            .to_owned();
        let bytes = response.bytes().await.map_err(|_| failure)?;
        ContentDigest::verify_header(&digest, &bytes).map_err(|e| e.to_string())?;
        Ok(bytes.to_vec())
    }
    async fn pull(&self, path: &str, have: &str) -> Result<Option<Vec<u8>>, String> {
        if have.is_empty() {
            let snapshot = self
                .replica(path, self.get(&format!("{path}/snapshot")), NETWORK)
                .await?;
            return Self::binary(snapshot, NETWORK).await.map(Some);
        }
        let version: Value = serde_json::from_str(have).map_err(|e| e.to_string())?;
        let pull = self
            .post(&format!("{path}/pull"))
            .json(&json!({"have":version}));
        let response = self.replica(path, pull, NETWORK).await?;
        if response.status() == StatusCode::NO_CONTENT {
            return Ok(None);
        }
        Self::binary(response, NETWORK).await.map(Some)
    }
    async fn version(&self, path: &str) -> Result<String, String> {
        self.request_version(path, self.get(&format!("{path}/version")))
            .await
    }
    async fn request_version(&self, path: &str, request: RequestBuilder) -> Result<String, String> {
        let response = self
            .replica(path, request, NETWORK)
            .await?
            .error_for_status()
            .map_err(|_| NETWORK)?;
        Ok(response.json::<Value>().await.map_err(|_| NETWORK)?["version"].to_string())
    }
    async fn push(&self, path: &str, data: Vec<u8>, sent: &str) -> Result<String, String> {
        let request = self
            .post(&format!("{path}/push"))
            .header("Content-Type", "application/octet-stream")
            .header("Content-Digest", ContentDigest::of(&data).to_header_value())
            .body(data);
        let committed = self.request_version(path, request).await?;
        if !covers(&committed, sent)? {
            return Err("上传版本尚未确认".into());
        }
        Ok(committed)
    }
    async fn note(&self, id: &str) -> Result<Vec<u8>, String> {
        let _exchange = self.host.exchange.lock().await;
        if !self.host.with_store(self.instance, |s| s.syncable(id))? {
            return Err(PURGED.into());
        }
        let path = format!("docs/{id}");
        let mut remote = self.version(&path).await?;
        let (delta, have, pending) = self
            .host
            .with_store(self.instance, |s| s.outgoing(id, &remote))?;
        if !delta.is_empty() {
            remote = self.push(&path, delta, &have).await?;
        }
        if pending {
            self.host
                .with_store(self.instance, |s| s.acknowledge(id, &have))?;
        }
        if covers(&have, &remote)? {
            return Ok(vec![]);
        }
        Ok(self.pull(&path, &have).await?.unwrap_or_default())
    }
    async fn listen(
        &self,
        reconnecting: bool,
        changed: tauri::ipc::Channel<Option<String>>,
    ) -> Result<(), String> {
        let mut url = reqwest::Url::parse(&self.host.origin).map_err(|_| NETWORK)?;
        let scheme = match url.scheme() {
            "https" => "wss",
            "http" if url.host_str() == Some("127.0.0.1") => "ws",
            _ => return Err(NETWORK.into()),
        };
        url.set_scheme(scheme).map_err(|_| NETWORK)?;
        url.set_path("/ws/v1");
        let (mut socket, _) = connect_async(url.as_str()).await.map_err(|_| NETWORK)?;
        let auth = json!({"type":"AUTH", "accessToken":self.token});
        socket
            .send(Message::text(auth.to_string()))
            .await
            .map_err(|_| NETWORK)?;
        if reconnecting {
            changed.send(None).map_err(|_| STALE)?;
        }
        while let Some(frame) = socket.next().await {
            if let Message::Text(text) = frame.map_err(|_| NETWORK)? {
                let event: Value = serde_json::from_str(&text).map_err(|_| NETWORK)?;
                if event["type"] == "ASSET_READY" {
                    changed
                        .send(Some(event["hash"].as_str().ok_or(NETWORK)?.to_string()))
                        .map_err(|_| STALE)?;
                } else if event["type"] == "CHANGED" {
                    let target = if event["replica"] == "workspace" {
                        "workspace".to_owned()
                    } else {
                        serde_json::from_value::<Uuid>(event["docId"].clone())
                            .map_err(|_| NETWORK)?
                            .to_string()
                    };
                    changed.send(Some(target)).map_err(|_| STALE)?;
                }
            }
        }
        Ok(())
    }
    async fn sync_directory(&self) -> Result<Vec<String>, String> {
        let have = self.host.with_store(self.instance, |s| s.have())?;
        let remote = self.pull("workspace", &have).await?;
        let (pending, ids) = self
            .host
            .with_store(self.instance, |s| s.reconcile(remote.as_deref()))?;
        if let Some(data) = pending {
            let version = self.version("workspace").await?;
            let delta = directory_updates(&data, &version)?;
            if !delta.is_empty() {
                self.push("workspace", delta, &directory_version(&data)?)
                    .await?;
            }
            self.host
                .with_store(self.instance, |s| s.confirm_directory(&data))?;
        }
        Ok(ids)
    }
    async fn prepare_purge(
        &self,
        target: Uuid,
    ) -> Result<Option<note_client::PurgePreview>, String> {
        let _exchange = self.host.exchange.lock().await;
        self.sync_directory().await?;
        let Some(mut preview) = self
            .host
            .with_store(self.instance, |s| s.purge_preview(target))?
        else {
            return Ok(None);
        };
        for member in &mut preview.body.members {
            if member.kind == note_client::WorkspaceEntryKind::Note {
                let version = self.version(&format!("docs/{}", member.id)).await?;
                member.version = Some(serde_json::from_str(&version).map_err(|_| NETWORK)?);
            }
        }
        Ok(Some(preview))
    }
    async fn sync(&self) -> Result<Vec<String>, String> {
        let _exchange = self.host.exchange.lock().await;
        let ids = self.sync_directory().await?;
        // A failed check leaves the candidate intact for the next poll. Never
        // upload an orphan or block unrelated bodies on its final version.
        for id in self
            .host
            .with_store(self.instance, |s| s.unchecked_deletions())?
        {
            match self.version(&format!("docs/{id}")).await {
                Err(e) if e == UNAUTHORIZED || e == STALE => return Err(e),
                Err(e) if e == PURGED => (),
                _ => eprintln!("暂时无法核对最终版本，已保留本机数据"),
            }
        }
        Ok(ids)
    }
    async fn download(&self, id: Uuid, now: f64) -> Result<(), String> {
        let path = format!("docs/{id}");
        let response = self
            .replica(&path, self.get(&format!("{path}/snapshot")), UNAVAILABLE)
            .await?;
        if response.status() == StatusCode::CONFLICT {
            if response.json::<Value>().await.map_err(|_| NETWORK)?["code"] == "DOC_NOT_INITIALIZED"
            {
                return Err("等待创建端上传首份正文，请稍后重新打开".into());
            }
            return Err(NETWORK.into());
        }
        let data = Self::binary(response, UNAVAILABLE).await?;
        self.host
            .with_store(self.instance, |s| s.cache(&id.to_string(), &data, now))
    }
}
impl Accounts {
    fn remote(&self, instance: Uuid, failure: &str) -> Result<Remote<'_>, String> {
        let guard = self.active.lock().unwrap();
        let owner = guard
            .as_ref()
            .filter(|a| a.instance == instance)
            .ok_or(STALE)?;
        Ok(Remote {
            host: self,
            instance,
            token: owner.access.clone().ok_or(failure)?,
            tasks: owner.tasks.clone(),
        })
    }
    pub async fn listen(
        &self,
        instance: Uuid,
        reconnecting: bool,
        changed: tauri::ipc::Channel<Option<String>>,
    ) -> Result<(), String> {
        let remote = self.remote(instance, NETWORK)?;
        let stop = {
            let mut guard = self.active.lock().unwrap();
            let active = guard
                .as_mut()
                .filter(|a| a.instance == instance)
                .ok_or(STALE)?;
            active.notifications.cancel();
            active.notifications = active.tasks.child_token();
            active.notifications.clone()
        };
        stop.run_until_cancelled(remote.listen(reconnecting, changed))
            .await
            .unwrap_or(Ok(()))
    }
    // Decide under the store lock after the fetch. The user may have opened
    // or closed the target while the HTTP request was in flight.
    pub async fn sync_note(&self, instance: Uuid, id: Uuid, now: f64) -> Result<NoteSync, String> {
        let remote = self.remote(instance, NETWORK)?;
        let data = match remote
            .tasks
            .run_until_cancelled(remote.note(&id.to_string()))
            .await
            .ok_or(STALE)?
        {
            Err(e) if e == PURGED => return Ok(NoteSync::Purged),
            result => result?,
        };
        let mut guard = self.active.lock().unwrap();
        let owner = guard
            .as_mut()
            .filter(|a| a.instance == instance)
            .ok_or(STALE)?;
        let key = id.to_string();
        if !owner.store.syncable(&key).map_err(|e| e.to_string())? {
            return Ok(NoteSync::Purged);
        }
        if data.is_empty() {
            return Ok(NoteSync::Synced);
        }
        if owner.store.is_open(&key) {
            // Only the live writer needs a UI barrier. Keep verified bytes
            // native so even a large update never crosses IPC twice.
            owner.incoming = Some((id, data));
            return Ok(NoteSync::Merge);
        }
        owner
            .store
            .receive(&key, &data, now)
            .map_err(|e| e.to_string())?;
        Ok(NoteSync::Updated)
    }
    pub fn merge_note(&self, instance: Uuid, id: Uuid, now: f64) -> Result<Option<String>, String> {
        let mut guard = self.active.lock().unwrap();
        let owner = guard
            .as_mut()
            .filter(|a| a.instance == instance)
            .ok_or(STALE)?;
        let (_, bytes) = owner
            .incoming
            .take_if(|(key, _)| *key == id)
            .ok_or("请重新拉取笔记")?;
        owner
            .store
            .receive(&id.to_string(), &bytes, now)
            .map_err(|e| e.to_string())
    }
    pub async fn prepare_purge(
        &self,
        instance: Uuid,
        target: Uuid,
    ) -> Result<Option<note_client::PurgePreview>, String> {
        let remote = self.remote(instance, NETWORK)?;
        remote
            .tasks
            .run_until_cancelled(remote.prepare_purge(target))
            .await
            .ok_or(STALE)?
    }
    pub async fn purge(&self, instance: Uuid, body: Value) -> Result<(), String> {
        let remote = self.remote(instance, NETWORK)?;
        let request = remote.post("workspace/purge").json(&body);
        let response = remote
            .tasks
            .run_until_cancelled(remote.send(request, NETWORK))
            .await
            .ok_or(STALE)??;
        match response.status() {
            StatusCode::OK => Ok(()),
            StatusCode::CONFLICT => Err("VERSION_CHANGED".into()),
            _ => Err(NETWORK.into()),
        }
    }
    pub async fn synchronize(&self, instance: Uuid) -> Result<Vec<String>, String> {
        let remote = self.remote(instance, NETWORK)?;
        remote
            .tasks
            .run_until_cancelled(remote.sync())
            .await
            .ok_or(STALE)?
    }
    pub async fn open_note(&self, instance: Uuid, id: Uuid, now: f64) -> Result<String, String> {
        let key = id.to_string();
        if !self.with_store(instance, |s| s.cached(&key))? {
            let remote = self.remote(instance, UNAVAILABLE)?;
            remote
                .tasks
                .run_until_cancelled(remote.download(id, now))
                .await
                .ok_or(STALE)??;
        }
        self.with_store(instance, |s| s.execute("open", &key, now))
    }
    fn with_local<T>(
        &self,
        instance: Uuid,
        work: impl FnOnce(&mut Store, &mut Store) -> Result<T, Box<dyn std::error::Error>>,
    ) -> Result<T, String> {
        let mut guard = self.active.lock().unwrap();
        let owner = guard
            .as_mut()
            .filter(|a| a.instance == instance && a.user().is_some())
            .ok_or(STALE)?;
        let mut local = Store::open(self.root.join("local")).map_err(|e| e.to_string())?;
        work(&mut owner.store, &mut local).map_err(|e| e.to_string())
    }
    pub fn local_notes(&self, instance: Uuid) -> Result<String, String> {
        self.with_local(instance, |_, local| local.execute("list", "", 0.))
    }
    pub fn copy_local(&self, instance: Uuid, ids: &[Uuid], now: f64) -> Result<CopyResult, String> {
        self.with_local(instance, |target, local| target.copy_from(local, ids, now))
    }
}

#[cfg(all(test, windows))]
mod tests {
    use super::*;
    use crate::account::Choice;

    async fn synchronize(host: &Accounts, instance: Uuid) {
        for id in host.synchronize(instance).await.unwrap() {
            let id = id.parse().unwrap();
            if host.sync_note(instance, id, 10.).await.unwrap() == NoteSync::Merge {
                host.merge_note(instance, id, 10.).unwrap();
            }
        }
    }

    #[tokio::test]
    #[ignore = "requires the local sync server on port 3000"]
    async fn purge_recovers_offline_text_and_pending_pdf_without_recreating_the_original() {
        let root = tempfile::tempdir().unwrap();
        let host = Accounts::new(root.path().to_owned(), "http://127.0.0.1:3000").unwrap();
        let session = host
            .enter(
                None,
                Choice::Register {
                    email: format!("{}@example.org", Uuid::now_v7()),
                    password: "windows test password".into(),
                },
            )
            .await
            .unwrap();
        let instance = session.instance;
        let op = |action: &str, arg: &str| -> Value {
            serde_json::from_str(
                &host
                    .with_store(instance, |s| s.execute(action, arg, 1.))
                    .unwrap(),
            )
            .unwrap()
        };
        let folder = json!({"type":"folder","title":"课程"});
        op("directory", &folder.to_string());
        let target = op("list", "")[1][0]["id"].clone();
        let seed = json!({"title":"讲义","parent":target,"pages":[{"bounds":[10,20,610,820],"unit":1,"rotation":90}]});
        let pdf = include_bytes!("../../../../docs/assets/pdf_reference.pdf");
        let input = [seed.to_string().as_bytes(), b"\n", pdf].concat();
        let course: Value = serde_json::from_str(
            &host
                .with_store(instance, |s| s.import_pdf(&input, 1.))
                .unwrap(),
        )
        .unwrap();
        let course = course["entry"]["id"].as_str().unwrap();
        let clean = op(
            "create",
            &json!({"title":"已同步", "parent":target, "pages":[]}).to_string(),
        );
        let clean = clean["entry"]["id"].as_str().unwrap();
        let body = op(
            "create",
            &json!({"title":"草稿", "parent":target, "pages":[]}).to_string(),
        );
        let draft = body["entry"]["id"].as_str().unwrap();
        op(
            "directory",
            &json!({"type":"trash","id":target,"trashed":true}).to_string(),
        );
        synchronize(&host, instance).await;
        let preview = host
            .prepare_purge(instance, target.as_str().unwrap().parse().unwrap())
            .await
            .unwrap()
            .unwrap();
        assert_eq!(preview.paths.len(), 4);
        assert!(preview.paths.iter().any(|path| path == "课程 / 讲义"));
        let request = serde_json::to_value(preview.body).unwrap();
        op(
            "edit",
            &json!({"type":"markdown", "version":body["entry"]["version"],
            "edit":{"op":"insert","after":body["pages"][0]["id"],"text":"离线文字"}})
            .to_string(),
        );
        op("close", "");
        host.purge(instance, request.clone()).await.unwrap();
        host.purge(instance, request).await.unwrap();
        // The body endpoint may report the deletion before the workspace pull.
        assert_eq!(
            host.sync_note(instance, draft.parse().unwrap(), 2.)
                .await
                .unwrap(),
            NoteSync::Purged
        );
        assert!(host.synchronize(instance).await.unwrap().is_empty());
        let list = op("list", "");
        assert_eq!(list[0].as_array().unwrap().len(), 2);
        assert!(
            list[1]
                .as_array()
                .unwrap()
                .iter()
                .all(|item| item["recovery"] == true)
        );
        assert!(!host.with_store(instance, |s| s.cached(clean)).unwrap());
        // A stale sidebar click must send a distinct signal to the WebView.
        assert_eq!(
            host.open_note(instance, clean.parse().unwrap(), 3.)
                .await
                .unwrap_err(),
            PURGED
        );
        assert!(
            op("open", draft)["sections"]
                .to_string()
                .contains("离线文字")
        );
        let saved = op("save_recovery", draft);
        assert_ne!(saved, draft);
        op("close", "");
        op("discard_recovery", draft);
        assert!(
            op("open", saved.as_str().unwrap())["sections"]
                .to_string()
                .contains("离线文字")
        );
        let saved_pdf = op("save_recovery", course);
        op("discard_recovery", course);
        op("open", saved_pdf.as_str().unwrap());
        assert_eq!(host.with_store(instance, |s| s.asset(true)).unwrap(), pdf);
        assert_eq!(host.synchronize(instance).await.unwrap().len(), 2);
        host.enter(Some(instance), Choice::Logout).await.unwrap();
    }

    #[tokio::test]
    #[ignore = "requires the local sync server on port 3000"]
    async fn two_windows_stores_download_on_open_and_merge_offline_edits() {
        let root = tempfile::tempdir().unwrap();
        let device =
            |name: &str| Accounts::new(root.path().join(name), "http://127.0.0.1:3000").unwrap();
        let a = device("A");
        let b = device("B");
        let email = format!("{}@example.org", Uuid::now_v7());
        let password = "windows test password".to_string();
        let first = a
            .enter(
                None,
                Choice::Register {
                    email: email.clone(),
                    password: password.clone(),
                },
            )
            .await
            .unwrap();
        let second = b
            .enter(None, Choice::Login { email, password })
            .await
            .unwrap();
        let (x, y) = (first.instance, second.instance);
        let create = r#"{"title":"网络同步","pages":[]}"#;
        let note: Value = serde_json::from_str(
            &a.with_store(x, |s| s.execute("create", create, 1.))
                .unwrap(),
        )
        .unwrap();
        let id = note["entry"]["id"].as_str().unwrap();
        synchronize(&a, x).await;
        synchronize(&b, y).await;
        let list = |host: &Accounts, instance| -> Value {
            serde_json::from_str(
                &host
                    .with_store(instance, |s| s.execute("list", "", 2.))
                    .unwrap(),
            )
            .unwrap()
        };
        let items = list(&b, y);
        assert_eq!(items[0], json!([]));
        assert_eq!(items[1][0]["id"], id);
        b.open_note(y, id.parse().unwrap(), 3.).await.unwrap();
        let rename = json!({"type":"rename","id":id,"title":"新标题"});
        b.with_store(y, |s| s.execute("directory", &rename.to_string(), 4.))
            .unwrap();
        synchronize(&b, y).await;
        synchronize(&a, x).await;
        assert_eq!(list(&a, x)[1][0]["title"], "新标题");
        // Both writers start from the cached page and draw before either reconnects.
        let page = &note["pages"][0]["id"];
        for (host, instance, offset) in [(&a, x, 0.2), (&b, y, 0.5)] {
            let pen = json!({"type":"pen","page":page,"thinning":5.0/9.0,"multiply":false,"samples":[[offset,0.1,1],[offset,0.4,1]],"width":0.01,"color":123});
            host.with_store(instance, |s| s.execute("edit", &pen.to_string(), 5.))
                .unwrap();
        }
        let insert = json!({"type":"add","after":page});
        let edited: Value = serde_json::from_str(
            &b.with_store(y, |s| s.execute("edit", &insert.to_string(), 6.))
                .unwrap(),
        )
        .unwrap();
        let text = json!({"type":"markdown", "version":edited["entry"]["version"],
            "edit":{"op":"insert","after":page,"text":"离线原稿"}});
        let draft: Value = serde_json::from_str(
            &b.with_store(y, |s| s.execute("edit", &text.to_string(), 7.))
                .unwrap(),
        )
        .unwrap();
        let section = &draft["sections"][0];
        let hash = b.with_store(y, |s| s.store_layout(b"layout")).unwrap();
        let publish = json!({"type":"markdown", "version":draft["entry"]["version"],
            "edit":{"op":"publish","id":section["id"],"sourceHash":section["sourceHash"],"hash":hash,"count":1}});
        let published: Value = serde_json::from_str(
            &b.with_store(y, |s| s.execute("edit", &publish.to_string(), 7.))
                .unwrap(),
        )
        .unwrap();
        let pen = json!({"type":"pen","page":published["sections"][0]["sheets"][0]["id"],"thinning":5.0/9.0,"multiply":false,"samples":[[0.3,0.1,1],[0.3,0.4,1]],"width":0.01,"color":123});
        b.with_store(y, |s| s.execute("edit", &pen.to_string(), 7.))
            .unwrap();
        drop(b);
        let b = device("B");
        let y = b
            .enter(
                None,
                Choice::Open {
                    profile: second.profile,
                },
            )
            .await
            .unwrap()
            .instance;
        // The restarted device has no access token yet but can reopen all offline edits.
        assert!(b.synchronize(y).await.is_err());
        let offline: Value =
            serde_json::from_str(&b.open_note(y, id.parse().unwrap(), 7.).await.unwrap()).unwrap();
        assert_eq!(offline["pages"][0]["ink"].as_array().unwrap().len(), 1);
        assert_eq!(
            offline["sections"][0]["sheets"][0]["ink"]
                .as_array()
                .unwrap()
                .len(),
            1
        );
        b.renew(y).await.unwrap();
        // The server accepted A's stroke but its acknowledgement never reached SQLite.
        let path = format!("docs/{id}");
        let remote = a.remote(x, NETWORK).unwrap();
        let version = remote.version(&path).await.unwrap();
        let (delta, sent, _) = a.with_store(x, |s| s.outgoing(id, &version)).unwrap();
        remote.push(&path, delta, &sent).await.unwrap();
        synchronize(&a, x).await;
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
        let changes = tauri::ipc::Channel::new(move |event| {
            if let tauri::ipc::InvokeResponseBody::Json(value) = event {
                tx.send(value).unwrap();
            }
            Ok(())
        });
        // The websocket has no ready frame. Retry an independent edit until
        // subscribed, then deliberately drop the first downloaded response.
        let notify = async {
            use tokio::time::{Duration, timeout};
            for rotation in [90, 180, 270, 0] {
                let action = json!({"type":"rotate", "page":page, "rotation":rotation});
                b.with_store(y, |s| s.execute("edit", &action.to_string(), 8.))
                    .unwrap();
                synchronize(&b, y).await;
                if let Ok(Some(event)) = timeout(Duration::from_secs(1), rx.recv()).await {
                    assert_eq!(event, json!(id).to_string());
                    return;
                }
            }
            panic!("missing note notification");
        };
        tokio::select! {
            result = a.listen(x, false, changes) => panic!("notification channel ended: {result:?}"),
            () = notify => (),
        }
        assert_eq!(
            a.sync_note(x, id.parse().unwrap(), 10.).await.unwrap(),
            NoteSync::Merge
        );
        synchronize(&a, x).await;
        let body: Value =
            serde_json::from_str(&a.with_store(x, |s| s.execute("retry", "", 7.)).unwrap())
                .unwrap();
        assert_eq!(body["pages"].as_array().unwrap().len(), 2);
        assert_eq!(body["pages"][0]["ink"].as_array().unwrap().len(), 2);
        assert_eq!(body["undo"], true);
        assert!(body["sections"].to_string().contains("离线原稿"));
        assert_eq!(body["sections"][0]["layout"]["hash"], hash);
        assert_eq!(body["sections"], offline["sections"]);
        assert!(a.with_store(x, |s| s.layout_asset(&hash)).is_err());
        // A different live note must not force an editor handshake for this update.
        let another: Value = serde_json::from_str(
            &a.with_store(x, |s| s.execute("create", create, 11.))
                .unwrap(),
        )
        .unwrap();
        b.with_store(y, |s| s.execute("edit", &insert.to_string(), 12.))
            .unwrap();
        synchronize(&b, y).await;
        assert_eq!(
            a.sync_note(x, id.parse().unwrap(), 13.).await.unwrap(),
            NoteSync::Updated
        );
        let current: Value =
            serde_json::from_str(&a.with_store(x, |s| s.execute("retry", "", 14.)).unwrap())
                .unwrap();
        assert_eq!(current, another);
        let body: Value =
            serde_json::from_str(&a.open_note(x, id.parse().unwrap(), 15.).await.unwrap()).unwrap();
        assert_eq!(body["pages"].as_array().unwrap().len(), 3);
        let pdf = include_bytes!("../../../../docs/assets/pdf_reference.pdf");
        let seed = json!({"title":"course","pages":[{"bounds":[10,20,610,820],"unit":1,"rotation":90},{"bounds":[0,0,800,600],"unit":1,"rotation":0}]});
        let input = [seed.to_string().as_bytes(), b"\n", pdf].concat();
        let imported: Value =
            serde_json::from_str(&a.with_store(x, |s| s.import_pdf(&input, 16.)).unwrap()).unwrap();
        let course = imported["entry"]["id"].as_str().unwrap().parse().unwrap();
        synchronize(&a, x).await;
        synchronize(&b, y).await;
        b.open_note(y, course, 17.).await.unwrap();
        assert!(
            !b.sync_assets(y, course, AssetMode::Open, |_| panic!())
                .await
                .unwrap()
        );
        let key = note_client::hash(pdf);
        let original = a
            .with_store(x, |s| {
                Ok(s.upload_state(&course.to_string(), &key)?.unwrap().0)
            })
            .unwrap();
        std::fs::write(&original, &pdf[..6000]).unwrap();
        assert!(
            !a.sync_assets(x, course, AssetMode::Background, |_| panic!())
                .await
                .unwrap()
        );
        assert_eq!(
            a.asset_management(x, "quota", None, None).await.unwrap()["reservedBytes"],
            0
        );
        std::fs::write(&original, pdf).unwrap();
        for _ in 0..30 {
            if a.sync_assets(x, course, AssetMode::Background, |_| panic!())
                .await
                .unwrap()
            {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(300)).await;
        }
        assert!(
            b.sync_assets(y, course, AssetMode::Background, |_| panic!())
                .await
                .unwrap()
        );
        assert!(b.with_store(y, |s| s.asset(true)).is_err());
        let temp = b
            .with_store(y, |s| {
                Ok(s.upload_state(&course.to_string(), &key)?.unwrap().0)
            })
            .unwrap()
            .with_extension(format!("{}.part", pdf.len()));
        std::fs::write(&temp, &pdf[..500]).unwrap();
        assert!(
            b.sync_assets(y, course, AssetMode::Open, |k| assert_eq!(k, key))
                .await
                .unwrap()
        );
        assert!(!temp.exists());
        let cached = b
            .with_store(y, |s| {
                Ok(s.upload_state(&course.to_string(), &key)?.unwrap().0)
            })
            .unwrap();
        std::fs::write(cached, b"bad").unwrap();
        assert!(
            b.sync_assets(y, course, AssetMode::Manual, |k| assert_eq!(k, key))
                .await
                .unwrap()
        );
        assert_eq!(b.with_store(y, |s| s.asset(true)).unwrap(), pdf);
        assert!(
            b.asset_management(y, "clear", Some(course), None)
                .await
                .is_err()
        );
        b.with_store(y, |s| s.execute("close", "", 18.)).unwrap();
        assert!(
            b.asset_management(y, "quota", None, None).await.unwrap()["usedBytes"]
                .as_u64()
                .unwrap()
                > 0
        );
        assert!(b.asset_management(y, "unused", None, None).await.unwrap()["assets"].is_array());
        let release = json!({"requestId":Uuid::now_v7(),"assets":[{"hash":key,"hiddenRefs":[]}]});
        assert_eq!(
            b.asset_management(y, "release", None, Some(release))
                .await
                .unwrap_err(),
            "VERSION_CHANGED"
        );
        assert_eq!(
            b.asset_management(y, "clear", Some(course), None)
                .await
                .unwrap(),
            1
        );
        assert!(
            b.sync_assets(y, course, AssetMode::Open, |k| assert_eq!(k, key))
                .await
                .unwrap()
        );
        b.enter(Some(y), Choice::Logout).await.unwrap();
        a.enter(Some(x), Choice::Logout).await.unwrap();
        let mut reopened = Store::open(
            root.path()
                .join("B/accounts")
                .join(first.profile.unwrap().user_id.to_string()),
        )
        .unwrap();
        let restored: Value =
            serde_json::from_str(&reopened.execute("open", id, 9.).unwrap()).unwrap();
        assert_eq!(restored["pages"], body["pages"]);
        assert_eq!(restored["sections"], body["sections"]);
    }
}
