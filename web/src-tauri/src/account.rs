use crate::{credentials, store::Store};
use reqwest::{Client, Response, StatusCode};
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::{path::PathBuf, sync::Mutex, time::Duration};
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

const STALE: &str = "工作区已切换";
const VAULT_ERROR: &str = "无法访问 Windows 凭据管理器";
const NETWORK: &str = "无法连接账号服务，请检查网络后重试";

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Profile {
    user_id: Uuid,
    email: String,
}
#[derive(Deserialize)]
#[serde(tag = "action", rename_all = "lowercase")]
pub enum Choice {
    Open { profile: Option<Profile> },
    Login { email: String, password: String },
    Register { email: String, password: String },
    Logout,
}
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Tokens {
    user_id: Uuid,
    access_token: String,
    expires_at: i64,
    refresh_token: Option<String>,
}
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Grant {
    user_id: Uuid,
    expires_at: i64,
}
#[derive(Serialize)]
pub struct Workspace {
    instance: Uuid,
    profile: Option<Profile>,
    grant: Option<Grant>,
    warning: Option<&'static str>,
}

struct Active {
    instance: Uuid,
    user: Option<Uuid>,
    access: Option<String>,
    tasks: CancellationToken,
    store: Store,
}
impl Active {
    fn accept(&mut self, tokens: Tokens) -> Option<Grant> {
        let now = std::time::UNIX_EPOCH.elapsed().ok()?.as_millis() as i64;
        if Some(tokens.user_id) != self.user
            || tokens.access_token.is_empty()
            || tokens.expires_at <= now
        {
            self.access = None;
            return None;
        }
        self.access = Some(tokens.access_token);
        Some(Grant {
            user_id: tokens.user_id,
            expires_at: tokens.expires_at,
        })
    }
}

pub struct Accounts {
    root: PathBuf,
    active: Mutex<Option<Active>>,
    origin: String,
    client: Client,
}
impl Accounts {
    pub fn new(root: PathBuf, origin: &str) -> Result<Self, reqwest::Error> {
        let loopback =
            reqwest::Url::parse(origin).is_ok_and(|url| url.host_str() == Some("127.0.0.1"));
        let client = Client::builder()
            .https_only(!loopback)
            .timeout(Duration::from_secs(15))
            .redirect(reqwest::redirect::Policy::none())
            .build()?;
        Ok(Self {
            root,
            active: Mutex::new(None),
            origin: origin.trim_end_matches('/').to_owned(),
            client,
        })
    }
    fn key(&self, id: Uuid) -> String {
        format!("{}/{id}", self.origin)
    }
    pub fn with_store<T>(
        &self,
        instance: Uuid,
        f: impl FnOnce(&mut Store) -> Result<T, Box<dyn std::error::Error>>,
    ) -> Result<T, String> {
        let mut guard = self.active.lock().unwrap();
        let active = guard
            .as_mut()
            .filter(|a| a.instance == instance)
            .ok_or(STALE)?;
        f(&mut active.store).map_err(|e| e.to_string())
    }
    fn post(&self, action: &str, body: serde_json::Value) -> reqwest::RequestBuilder {
        self.client
            .post(format!("{}/api/v1/auth/{action}", self.origin))
            .json(&body)
    }
    async fn tokens(response: Response) -> Result<Tokens, String> {
        match response.status() {
            StatusCode::CONFLICT => Err("该邮箱已注册，请直接登录".into()),
            StatusCode::UNAUTHORIZED => Err("邮箱或密码错误".into()),
            StatusCode::BAD_REQUEST => Err("请检查邮箱和密码格式".into()),
            code if code.is_success() => response
                .json()
                .await
                .map_err(|_| "账号服务返回的会话无效".into()),
            _ => Err(NETWORK.into()),
        }
    }
    pub async fn enter(&self, previous: Option<Uuid>, choice: Choice) -> Result<Workspace, String> {
        // Only a freshly loaded WebView opens without an instance id. Bind it to
        // the current generation too, so a second reload invalidates older requests.
        let current = self.active.lock().unwrap().as_ref().map(|a| a.instance);
        if previous != current && !(previous.is_none() && matches!(choice, Choice::Open { .. })) {
            return Err(STALE.into());
        }
        let register = matches!(choice, Choice::Register { .. });
        let mut tokens = None;
        let mut logout = None;
        let mut warning = None;
        let profile = match choice {
            Choice::Open { profile } => profile,
            Choice::Login { email, password } | Choice::Register { email, password } => {
                let body = json!({
                    "email": email,
                    "password": password,
                    "deviceName": "Windows",
                    "credentialDelivery": "token"
                });
                let response = self
                    .post(if register { "register" } else { "login" }, body)
                    .send()
                    .await
                    .map_err(|_| NETWORK)?;
                let result = Self::tokens(response).await?;
                let user_id = result.user_id;
                tokens = Some(result);
                Some(Profile { user_id, email })
            }
            Choice::Logout => {
                let user = self
                    .active
                    .lock()
                    .unwrap()
                    .as_ref()
                    .filter(|a| Some(a.instance) == previous)
                    .and_then(|a| a.user)
                    .ok_or(STALE)?;
                let key = self.key(user);
                if let Some(secret) = credentials::read(&key).map_err(|_| VAULT_ERROR)? {
                    let result = self
                        .post(
                            "logout",
                            json!({"refreshToken":secret,"expectedUserId":user}),
                        )
                        .send()
                        .await;
                    if !result.is_ok_and(|r| {
                        r.status().is_success() || r.status() == StatusCode::UNAUTHORIZED
                    }) {
                        warning = Some("已在本机退出，未能撤销服务器会话");
                    }
                }
                logout = Some(key);
                None
            }
        };
        // Recheck after I/O, under the same lock as every store operation (including raw IPC).
        let mut guard = self.active.lock().unwrap();
        if current != guard.as_ref().map(|a| a.instance) {
            return Err(STALE.into());
        }
        let user = profile.as_ref().map(|p| p.user_id);
        let root = match user {
            Some(id) if id.get_version_num() == 7 => {
                self.root.join("accounts").join(id.to_string())
            }
            Some(_) => return Err("账号标识无效".into()),
            None => self.root.join("local"),
        };
        let same = guard.as_ref().is_some_and(|a| a.user == user);
        let next = if same {
            None
        } else {
            Some(Store::open(root).map_err(|e| e.to_string())?)
        };
        if let Some(old) = guard.as_ref() {
            old.store.ensure_saved().map_err(|e| e.to_string())?;
        }
        if let Some(t) = &tokens {
            let secret = t
                .refresh_token
                .as_deref()
                .filter(|s| !s.is_empty())
                .ok_or("缺少长期凭据")?;
            credentials::write(&self.key(t.user_id), secret).map_err(|_| VAULT_ERROR)?;
        }
        if let Some(key) = logout {
            credentials::delete(&key).map_err(|_| VAULT_ERROR)?;
        }
        if let Some(old) = guard.as_mut() {
            old.store
                .execute("close", "", 0.)
                .map_err(|e| e.to_string())?;
            old.tasks.cancel();
        }
        let instance = Uuid::now_v7();
        let store = next.unwrap_or_else(|| guard.take().unwrap().store);
        let mut active = Active {
            instance,
            user,
            store,
            access: None,
            tasks: CancellationToken::new(),
        };
        let grant = tokens.and_then(|t| active.accept(t));
        *guard = Some(active);
        Ok(Workspace {
            instance,
            profile,
            grant,
            warning,
        })
    }
    pub async fn renew(&self, instance: Uuid) -> Result<Option<Grant>, String> {
        let (user, tasks) = {
            let mut guard = self.active.lock().unwrap();
            let active = guard
                .as_mut()
                .filter(|a| a.instance == instance)
                .ok_or(STALE)?;
            active.access = None;
            (active.user.ok_or(STALE)?, active.tasks.clone())
        };
        let Some(secret) = credentials::read(&self.key(user)).map_err(|_| VAULT_ERROR)? else {
            return Ok(None);
        };
        let request = async {
            let response = self
                .post("refresh", json!({"refreshToken":secret}))
                .send()
                .await
                .map_err(|_| NETWORK)?;
            if response.status() == StatusCode::UNAUTHORIZED {
                return Ok(None);
            }
            Self::tokens(response).await.map(Some)
        };
        let result = tokio::select! {
            _ = tasks.cancelled() => return Err(STALE.into()),
            result = request => result?,
        };
        let mut guard = self.active.lock().unwrap();
        let owner = guard
            .as_mut()
            .filter(|a| a.instance == instance)
            .ok_or(STALE)?;
        Ok(result.and_then(|t| owner.accept(t)))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn open(user: Uuid) -> Choice {
        Choice::Open {
            profile: Some(Profile {
                user_id: user,
                email: format!("{user}@example.com"),
            }),
        }
    }

    #[tokio::test]
    async fn account_switch_preserves_legacy_store_and_rejects_late_ipc_even_on_reentry() {
        let root = tempfile::tempdir().unwrap();
        let local = root.path().join("local");
        let create = r#"{"title":"legacy","pages":[]}"#;
        Store::open(local.clone())
            .unwrap()
            .execute("create", create, 1.)
            .unwrap();
        let accounts = Accounts::new(root.path().into(), "http://127.0.0.1").unwrap();
        let list = |id| accounts.with_store(id, |s| s.execute("list", "", 0.));
        let initial = accounts
            .enter(None, Choice::Open { profile: None })
            .await
            .unwrap();
        assert!(list(initial.instance).unwrap().contains("legacy"));
        let alice = Uuid::now_v7();
        let a = accounts
            .enter(Some(initial.instance), open(alice))
            .await
            .unwrap();
        assert_eq!(list(a.instance).unwrap(), "[[],[]]");
        let bytes = include_bytes!("../../../tests/fixtures/media/sample_64x48.png");
        let digest = note_client::hash(bytes);
        accounts
            .with_store(a.instance, |store| {
                store.import_image(bytes, None)?;
                store.execute("create", &create.replace("legacy", "Private"), 2.)
            })
            .unwrap();
        let b = accounts
            .enter(Some(a.instance), open(Uuid::now_v7()))
            .await
            .unwrap();
        assert!(
            accounts
                .with_store(a.instance, |store| store.execute("create", create, 3.))
                .is_err()
        );
        assert_eq!(list(b.instance).unwrap(), "[[],[]]");
        assert!(
            accounts
                .with_store(b.instance, |store| store.image(&digest))
                .is_err()
        );
        let again = accounts.enter(Some(b.instance), open(alice)).await.unwrap();
        assert!(list(a.instance).is_err());
        assert!(list(again.instance).unwrap().contains("Private"));
        assert_eq!(
            accounts
                .with_store(again.instance, |store| store.image(&digest))
                .unwrap(),
            bytes
        );
        let guest = accounts
            .enter(Some(again.instance), Choice::Open { profile: None })
            .await
            .unwrap();
        assert!(list(guest.instance).unwrap().contains("legacy"));
        assert!(!list(guest.instance).unwrap().contains("Private"));
    }

    #[cfg(windows)]
    #[tokio::test]
    async fn native_credentials_stay_out_of_ipc_and_a_wrong_identity_cannot_renew() {
        use std::io::{BufRead, BufReader, Read, Write};
        let server = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let root = tempfile::tempdir().unwrap();
        let accounts = Accounts::new(
            root.path().into(),
            &format!("http://{}", server.local_addr().unwrap()),
        )
        .unwrap();
        let user = Uuid::now_v7();
        let worker = std::thread::spawn(move || {
            for action in ["register", "refresh", "refresh", "logout"] {
                let (mut socket, _) = server.accept().unwrap();
                let mut reader = BufReader::new(&mut socket);
                let mut headers = String::new();
                while !headers.ends_with("\r\n\r\n") {
                    assert!(reader.read_line(&mut headers).unwrap() > 0);
                }
                assert!(headers.starts_with(&format!("POST /api/v1/auth/{action} ")));
                let length = headers
                    .to_lowercase()
                    .lines()
                    .find_map(|line| {
                        line.strip_prefix("content-length: ")
                            .map(|s| s.parse::<usize>().unwrap())
                    })
                    .unwrap();
                let mut bytes = vec![0; length];
                reader.read_exact(&mut bytes).unwrap();
                let body: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
                if action == "register" {
                    assert_eq!(body["credentialDelivery"], "token")
                } else {
                    assert_eq!(body["refreshToken"], "native-secret")
                }
                let reply = if action == "logout" {
                    String::new()
                } else {
                    let id = if action == "register" {
                        user
                    } else {
                        Uuid::now_v7()
                    };
                    json!({
                        "userId": id, "accessToken": "short-secret",
                        "expiresAt": 4102444800000_i64, "refreshToken": "native-secret"
                    })
                    .to_string()
                };
                write!(
                    socket,
                    "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{reply}",
                    reply.len()
                )
                .unwrap();
            }
        });
        let session = accounts
            .enter(
                None,
                Choice::Register {
                    email: "windows@example.com".into(),
                    password: "test password".into(),
                },
            )
            .await
            .unwrap();
        assert!(!serde_json::to_string(&session).unwrap().contains("secret"));
        assert!(accounts.renew(session.instance).await.unwrap().is_none());
        let again = accounts
            .enter(Some(session.instance), open(user))
            .await
            .unwrap();
        assert!(accounts.renew(again.instance).await.unwrap().is_none());
        accounts
            .enter(Some(again.instance), Choice::Logout)
            .await
            .unwrap();
        worker.join().unwrap();
        assert!(credentials::read(&accounts.key(user)).unwrap().is_none());
    }
}
