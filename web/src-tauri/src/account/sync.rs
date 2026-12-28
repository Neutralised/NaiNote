use super::{Accounts, STALE, Store};
use note_client::{ContentDigest, covers, directory_updates, directory_version};
use reqwest::{RequestBuilder, StatusCode};
use serde_json::{Value, json};
use uuid::Uuid;

const UNAVAILABLE: &str = "正文尚未下载，请检查网络和登录状态后重试";
const NETWORK: &str = "同步请求失败，请稍后重试";

// HTTP never holds the store lock. Every completion is scoped to the same instance.
struct Remote<'a> {
    host: &'a Accounts,
    instance: Uuid,
    token: String,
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
    async fn binary(&self, request: RequestBuilder) -> Result<Option<Vec<u8>>, String> {
        let response = request.send().await.map_err(|_| UNAVAILABLE)?;
        if response.status() == StatusCode::NO_CONTENT {
            return Ok(None);
        }
        if response.status() == StatusCode::CONFLICT {
            if response.json::<Value>().await.map_err(|_| NETWORK)?["code"] == "DOC_NOT_INITIALIZED"
            {
                return Err("等待创建端上传首份正文，请稍后重新打开".into());
            }
            return Err(NETWORK.into());
        }
        let response = response.error_for_status().map_err(|_| UNAVAILABLE)?;
        let digest = response
            .headers()
            .get("content-digest")
            .and_then(|h| h.to_str().ok())
            .ok_or("缺少下载摘要")?
            .to_owned();
        let bytes = response.bytes().await.map_err(|_| UNAVAILABLE)?;
        ContentDigest::verify_header(&digest, &bytes).map_err(|e| e.to_string())?;
        Ok(Some(bytes.to_vec()))
    }
    async fn version(&self, request: RequestBuilder) -> Result<String, String> {
        let response = request
            .send()
            .await
            .and_then(|r| r.error_for_status())
            .map_err(|_| NETWORK)?;
        Ok(response.json::<Value>().await.map_err(|_| NETWORK)?["version"].to_string())
    }
    async fn push(&self, path: &str, data: Vec<u8>, sent: &str) -> Result<(), String> {
        let request = self
            .post(&format!("{path}/push"))
            .header("Content-Type", "application/octet-stream")
            .header("Content-Digest", ContentDigest::of(&data).to_header_value())
            .body(data);
        if !covers(&self.version(request).await?, sent)? {
            return Err("上传版本尚未确认".into());
        }
        Ok(())
    }
    async fn initialize(&self, id: &str) -> Result<(), String> {
        let (data, version) = self.host.with_store(self.instance, |s| s.initial(id))?;
        self.push(&format!("docs/{id}"), data, &version).await?;
        self.host
            .with_store(self.instance, |s| s.confirm_initial(id, &version))
    }
    async fn sync(&self) -> Result<(), String> {
        let have = self.host.with_store(self.instance, |s| s.have())?;
        let request = if have.is_empty() {
            self.get("workspace/snapshot")
        } else {
            let version: Value = serde_json::from_str(&have).map_err(|e| e.to_string())?;
            self.post("workspace/pull").json(&json!({"have":version}))
        };
        let remote = self.binary(request).await?;
        if remote.is_none() && have.is_empty() {
            return Err("缺少目录快照".into());
        }
        let (pending, ids) = self
            .host
            .with_store(self.instance, |s| s.reconcile(remote.as_deref()))?;
        if let Some(data) = pending {
            let version = self.version(self.get("workspace/version")).await?;
            let delta = directory_updates(&data, &version)?;
            if !delta.is_empty() {
                self.push("workspace", delta, &directory_version(&data)?)
                    .await?;
            }
            self.host
                .with_store(self.instance, |s| s.confirm_directory(&data))?;
        }
        let mut outcome = Ok(());
        for id in ids {
            if let Err(error) = self.initialize(&id).await {
                outcome = Err(error);
            }
        }
        outcome
    }
    async fn download(&self, id: Uuid, now: f64) -> Result<(), String> {
        let data = self
            .binary(self.get(&format!("docs/{id}/snapshot")))
            .await?
            .ok_or(UNAVAILABLE)?;
        self.host
            .with_store(self.instance, |s| s.cache(&id.to_string(), &data, now))
    }
}
impl Accounts {
    pub async fn synchronize(
        &self,
        instance: Uuid,
        note: Option<(Uuid, f64)>,
    ) -> Result<(), String> {
        let (token, tasks) = {
            let guard = self.active.lock().unwrap();
            let owner = guard
                .as_ref()
                .filter(|a| a.instance == instance)
                .ok_or(STALE)?;
            (
                owner.access.clone().ok_or(UNAVAILABLE)?,
                owner.tasks.clone(),
            )
        };
        let remote = Remote {
            host: self,
            instance,
            token,
        };
        tokio::select! {
            _ = tasks.cancelled() => Err(STALE.into()),
            result = async {
                match note {
                    Some((id, now)) => remote.download(id, now).await,
                    None => remote.sync().await,
                }
            } => result,
        }
    }
    pub fn local(&self, instance: Uuid, copy: Option<(Uuid, f64)>) -> Result<String, String> {
        let mut guard = self.active.lock().unwrap();
        let owner = guard
            .as_mut()
            .filter(|a| a.instance == instance && a.user().is_some())
            .ok_or(STALE)?;
        let mut local = Store::open(self.root.join("local")).map_err(|e| e.to_string())?;
        if let Some((id, now)) = copy {
            owner
                .store
                .copy_from(&local, &id.to_string(), now)
                .map_err(|e| e.to_string())?;
            return Ok("null".into());
        }
        local.execute("list", "", 0.).map_err(|e| e.to_string())
    }
}

#[cfg(all(test, windows))]
mod tests {
    use super::*;
    use crate::account::Choice;

    #[tokio::test]
    #[ignore = "requires the local sync server on port 3000"]
    async fn two_windows_stores_download_only_on_open() {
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
        a.synchronize(x, None).await.unwrap();
        b.synchronize(y, None).await.unwrap();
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
        b.synchronize(y, Some((id.parse().unwrap(), 3.)))
            .await
            .unwrap();
        let rename = json!({"type":"rename","id":id,"title":"新标题"});
        b.with_store(y, |s| s.execute("directory", &rename.to_string(), 4.))
            .unwrap();
        b.synchronize(y, None).await.unwrap();
        a.synchronize(x, None).await.unwrap();
        assert_eq!(list(&a, x)[1][0]["title"], "新标题");
        b.enter(Some(y), Choice::Logout).await.unwrap();
        a.enter(Some(x), Choice::Logout).await.unwrap();
        let mut reopened = Store::open(
            root.path()
                .join("B/accounts")
                .join(first.profile.unwrap().user_id.to_string()),
        )
        .unwrap();
        let body: Value = serde_json::from_str(&reopened.execute("open", id, 5.).unwrap()).unwrap();
        assert_eq!(body["pages"], note["pages"]);
        assert!(reopened.reconcile(None).unwrap().1.is_empty());
    }
}
