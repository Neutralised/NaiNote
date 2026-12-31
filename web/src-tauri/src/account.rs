mod sync;
use crate::{credentials, store::Store};
use reqwest::{Client, StatusCode};
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::{path::PathBuf, sync::Mutex, time::Duration};
pub use sync::{AssetMode, NoteSync};
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

const STALE: &str = "工作区已切换";
const VAULT_ERROR: &str = "无法访问 Windows 凭据管理器";
const NETWORK: &str = "无法连接账号服务，请检查网络后重试";

enum AuthError {
    Offline,
    Unauthorized,
    Rejected(&'static str),
}
impl AuthError {
    fn message(self) -> &'static str {
        match self {
            Self::Offline => NETWORK,
            Self::Unauthorized => "邮箱或密码错误",
            Self::Rejected(message) => message,
        }
    }
}

fn user_id<'de, D: serde::Deserializer<'de>>(deserializer: D) -> Result<Uuid, D::Error> {
    let id = Uuid::deserialize(deserializer)?;
    if id.get_version_num() != 7 || id.get_variant() != uuid::Variant::RFC4122 {
        return Err(serde::de::Error::custom("账号标识无效"));
    }
    Ok(id)
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Profile {
    #[serde(deserialize_with = "user_id")]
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
    #[serde(flatten)]
    grant: Grant,
    access_token: String,
    refresh_token: Option<String>,
}
#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Grant {
    #[serde(deserialize_with = "user_id")]
    user_id: Uuid,
    expires_at: i64,
}
#[derive(Serialize)]
#[serde(tag = "status", rename_all = "camelCase")]
pub enum Renewal {
    Granted { grant: Grant },
    Offline,
    Expired,
    Changed,
}
#[derive(Serialize)]
pub struct Workspace {
    instance: Uuid,
    profile: Option<Profile>,
    grant: Option<Grant>,
    warning: Option<&'static str>,
    recover: bool,
}

struct Active {
    instance: Uuid,
    profile: Option<Profile>,
    access: Option<String>,
    tasks: CancellationToken,
    notifications: CancellationToken,
    incoming: Option<(Uuid, Vec<u8>)>,
    store: Store,
}
impl Active {
    fn user(&self) -> Option<Uuid> {
        self.profile.as_ref().map(|p| p.user_id)
    }

    // A WebView reload loses the frontend instance, but native memory may still
    // contain the only copy of an edit. Transfer it to a fresh instance for retry.
    fn recover(&mut self) -> Workspace {
        self.tasks.cancel();
        self.tasks = CancellationToken::new();
        self.incoming = None;
        self.instance = Uuid::now_v7();
        self.access = None;
        Workspace {
            instance: self.instance,
            profile: self.profile.clone(),
            grant: None,
            warning: None,
            recover: true,
        }
    }
}

pub struct Accounts {
    root: PathBuf,
    active: Mutex<Option<Active>>,
    // Directory sync, note exchange and purge previews share a lane. Local writes stay independent.
    exchange: tokio::sync::Mutex<()>,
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
            exchange: tokio::sync::Mutex::new(()),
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
    async fn tokens(&self, action: &str, body: serde_json::Value) -> Result<Tokens, AuthError> {
        use AuthError::*;
        let response = self.post(action, body).send().await.map_err(|e| {
            if e.is_builder() {
                Rejected("账号服务地址无效")
            } else {
                Offline
            }
        })?;
        match response.status() {
            StatusCode::UNAUTHORIZED => return Err(Unauthorized),
            StatusCode::CONFLICT => return Err(Rejected("该邮箱已注册，请直接登录")),
            StatusCode::BAD_REQUEST => return Err(Rejected("请检查邮箱和密码格式")),
            StatusCode::REQUEST_TIMEOUT | StatusCode::TOO_MANY_REQUESTS => return Err(Offline),
            code if code.is_server_error() => return Err(Offline),
            code if !code.is_success() => return Err(Rejected("账号服务拒绝了请求")),
            _ => (),
        }
        // A connection lost while reading the body can be retried. Invalid JSON cannot.
        let data = response.bytes().await.map_err(|_| Offline)?;
        let tokens: Tokens =
            serde_json::from_slice(&data).map_err(|_| Rejected("账号服务返回的会话无效"))?;
        if tokens.access_token.trim().is_empty() {
            return Err(Rejected("账号服务返回的会话无效"));
        }
        let now = std::time::UNIX_EPOCH
            .elapsed()
            .map_err(|_| Rejected("请检查系统时间"))?;
        if tokens.grant.expires_at <= now.as_millis() as i64 {
            return Err(Rejected("访问令牌已过期，请检查系统时间"));
        }
        Ok(tokens)
    }
    pub async fn enter(&self, previous: Option<Uuid>, choice: Choice) -> Result<Workspace, String> {
        // Only a freshly loaded WebView opens without an instance id. Bind it to
        // the current generation too, so a second reload invalidates older requests.
        let reload = previous.is_none() && matches!(choice, Choice::Open { .. });
        let (current, current_user) = {
            let mut guard = self.active.lock().unwrap();
            let current = guard.as_ref().map(|a| a.instance);
            if previous != current && !reload {
                return Err(STALE.into());
            }
            if let Some(active) = guard.as_mut() {
                if reload && active.store.has_pending() {
                    return Ok(active.recover());
                }
                active.store.ensure_saved().map_err(|e| e.to_string())?;
            }
            (current, guard.as_ref().and_then(Active::user))
        };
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
                let result = self
                    .tokens(if register { "register" } else { "login" }, body)
                    .await
                    .map_err(AuthError::message)?;
                let user_id = result.grant.user_id;
                tokens = Some(result);
                Some(Profile { user_id, email })
            }
            Choice::Logout => {
                let user = current_user.ok_or(STALE)?;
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
        if let Some(old) = guard.as_ref() {
            old.store.ensure_saved().map_err(|e| e.to_string())?;
        }
        let user = profile.as_ref().map(|p| p.user_id);
        let root = match user {
            Some(id) => self.root.join("accounts").join(id.to_string()),
            None => self.root.join("local"),
        };
        let same = current.is_some() && current_user == user;
        let next = if same {
            None
        } else {
            Some(Store::open(root).map_err(|e| e.to_string())?)
        };
        if let Some(t) = &tokens {
            let secret = t
                .refresh_token
                .as_deref()
                .filter(|s| !s.is_empty())
                .ok_or("缺少长期凭据")?;
            credentials::write(&self.key(t.grant.user_id), secret).map_err(|_| VAULT_ERROR)?;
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
        let (grant, access) = tokens.map(|t| (t.grant, t.access_token)).unzip();
        *guard = Some(Active {
            instance,
            profile: profile.clone(),
            store,
            access,
            tasks: CancellationToken::new(),
            notifications: CancellationToken::new(),
            incoming: None,
        });
        Ok(Workspace {
            instance,
            profile,
            grant,
            warning,
            recover: false,
        })
    }
    pub async fn renew(&self, instance: Uuid) -> Result<Renewal, String> {
        let (user, tasks) = {
            let mut guard = self.active.lock().unwrap();
            let active = guard
                .as_mut()
                .filter(|a| a.instance == instance)
                .ok_or(STALE)?;
            active.notifications.cancel();
            active.access = None;
            (active.user().ok_or(STALE)?, active.tasks.clone())
        };
        let Some(secret) = credentials::read(&self.key(user)).map_err(|_| VAULT_ERROR)? else {
            return Ok(Renewal::Expired);
        };
        let request = async {
            let tokens = match self.tokens("refresh", json!({"refreshToken":secret})).await {
                Ok(tokens) => tokens,
                Err(AuthError::Offline) => return Ok(Renewal::Offline),
                Err(AuthError::Unauthorized) => return Ok(Renewal::Expired),
                Err(AuthError::Rejected(message)) => return Err(message.into()),
            };
            let mut guard = self.active.lock().unwrap();
            let owner = guard
                .as_mut()
                .filter(|a| a.instance == instance)
                .ok_or(STALE)?;
            if tokens.grant.user_id != user {
                return Ok(Renewal::Changed);
            }
            owner.access = Some(tokens.access_token);
            Ok(Renewal::Granted {
                grant: tokens.grant,
            })
        };
        tokio::select! {
            _ = tasks.cancelled() => Err(STALE.into()),
            result = request => result,
        }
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
    async fn pending_save_blocks_side_effects_and_survives_webview_reload() {
        let root = tempfile::tempdir().unwrap();
        let server = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        server.set_nonblocking(true).unwrap();
        let accounts = Accounts::new(
            root.path().into(),
            &format!("http://{}", server.local_addr().unwrap()),
        )
        .unwrap();
        let user = Uuid::now_v7();
        let first = accounts.enter(None, open(user)).await.unwrap();
        let db = rusqlite::Connection::open(
            root.path()
                .join("accounts")
                .join(user.to_string())
                .join("notes.db"),
        )
        .unwrap();
        db.execute_batch("CREATE TRIGGER fail BEFORE INSERT ON records BEGIN SELECT RAISE(ABORT, 'disk full'); END;").unwrap();
        let create = r#"{"title":"pending draft","pages":[]}"#;
        let notes = |instance, op| accounts.with_store(instance, |s| s.execute(op, create, 1.));
        assert!(
            notes(first.instance, "create")
                .unwrap_err()
                .starts_with("SAVE:")
        );
        let other = Uuid::now_v7();
        for choice in [
            open(other),
            Choice::Register {
                email: "new@example.org".into(),
                password: "password".into(),
            },
            Choice::Logout,
        ] {
            assert!(
                matches!(accounts.enter(Some(first.instance), choice).await, Err(e) if e == "retry save first")
            );
        }
        assert_eq!(
            server.accept().unwrap_err().kind(),
            std::io::ErrorKind::WouldBlock
        );
        assert!(
            !root
                .path()
                .join("accounts")
                .join(other.to_string())
                .exists()
        );
        // Even a stale selection in WebView preferences cannot send the draft to another account.
        let reloaded = accounts.enter(None, open(other)).await.unwrap();
        assert!(reloaded.recover);
        assert_eq!(reloaded.profile.unwrap().user_id, user);
        assert!(notes(first.instance, "retry").is_err());
        assert!(
            notes(reloaded.instance, "retry")
                .unwrap_err()
                .starts_with("SAVE:")
        );
        db.execute_batch("DROP TRIGGER fail").unwrap();
        notes(reloaded.instance, "retry").unwrap();
        let next = accounts
            .enter(Some(reloaded.instance), open(other))
            .await
            .unwrap();
        assert_eq!(notes(next.instance, "list").unwrap(), "[[],[]]");
        let back = accounts
            .enter(Some(next.instance), open(user))
            .await
            .unwrap();
        assert_eq!(
            notes(back.instance, "list")
                .unwrap()
                .matches("pending draft")
                .count(),
            1
        );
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
                .with_store(b.instance, |store| store.image(&digest, None))
                .is_err()
        );
        let again = accounts.enter(Some(b.instance), open(alice)).await.unwrap();
        assert!(list(a.instance).is_err());
        assert!(list(again.instance).unwrap().contains("Private"));
        assert_eq!(
            accounts
                .with_store(again.instance, |store| store.image(&digest, None))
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
            let grant = |id: Uuid| {
                json!({
                    "userId": id, "accessToken": "short-secret",
                    "expiresAt": 4102444800000_i64, "refreshToken": "native-secret"
                })
                .to_string()
            };
            let signed_in = grant(user);
            let other = grant(Uuid::now_v7());
            for (action, reply, length) in [
                ("register", signed_in.as_str(), signed_in.len()),
                ("snapshot", "", 0),
                ("refresh", "{", 100), // Connection closed before Content-Length.
                ("refresh", "{", 1),   // Complete response containing malformed JSON.
                ("refresh", other.as_str(), other.len()),
                ("refresh", other.as_str(), other.len()),
                ("logout", "", 0),
            ] {
                let (mut socket, _) = server.accept().unwrap();
                let mut reader = BufReader::new(&mut socket);
                let mut headers = String::new();
                while !headers.ends_with("\r\n\r\n") {
                    assert!(reader.read_line(&mut headers).unwrap() > 0);
                }
                if action == "snapshot" {
                    assert!(headers.starts_with("GET /api/v1/workspace/snapshot "));
                    write!(socket, "HTTP/1.1 401 Unauthorized\r\nContent-Length: 0\r\nConnection: close\r\n\r\n").unwrap();
                    continue;
                }
                assert!(headers.starts_with(&format!("POST /api/v1/auth/{action} ")));
                let request_length = headers
                    .to_lowercase()
                    .lines()
                    .find_map(|line| {
                        line.strip_prefix("content-length: ")
                            .map(|s| s.parse::<usize>().unwrap())
                    })
                    .unwrap();
                let mut bytes = vec![0; request_length];
                reader.read_exact(&mut bytes).unwrap();
                let body: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
                if action == "register" {
                    assert_eq!(body["credentialDelivery"], "token")
                } else {
                    assert_eq!(body["refreshToken"], "native-secret")
                }
                write!(
                    socket,
                    "HTTP/1.1 200 OK\r\nContent-Length: {length}\r\nConnection: close\r\n\r\n{reply}"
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
        assert_eq!(
            accounts.synchronize(session.instance).await.unwrap_err(),
            "REPLICA_UNAUTHORIZED"
        );
        assert!(matches!(
            accounts.renew(session.instance).await.unwrap(),
            Renewal::Offline
        ));
        assert!(accounts.renew(session.instance).await.is_err());
        assert!(matches!(
            accounts.renew(session.instance).await.unwrap(),
            Renewal::Changed
        ));
        let again = accounts
            .enter(Some(session.instance), open(user))
            .await
            .unwrap();
        assert!(matches!(
            accounts.renew(again.instance).await.unwrap(),
            Renewal::Changed
        ));
        accounts
            .enter(Some(again.instance), Choice::Logout)
            .await
            .unwrap();
        worker.join().unwrap();
        let reopened = accounts.enter(None, open(user)).await.unwrap();
        assert!(matches!(
            accounts.renew(reopened.instance).await.unwrap(),
            Renewal::Expired
        ));
    }
}
