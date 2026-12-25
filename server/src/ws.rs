//! `/ws/v1` WebSocket change notification hub and authenticated connection lifecycle.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use axum::extract::State;
use axum::extract::ws::{Message, WebSocket, WebSocketUpgrade};
use axum::http::HeaderMap;
use axum::response::Response;
use chrono::Utc;
use futures_util::{SinkExt, StreamExt};
use serde::{Deserialize, Serialize};
use shared_core::{AssetHash, Uuid};
use tokio::sync::broadcast;

use crate::auth::{hash_token, verify_cookie_mode_origin, verify_token_mode_headers};
use crate::service::AppState;
use crate::store::CredentialDelivery;

const AUTH_HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(5);

#[derive(Clone, Debug, Serialize)]
#[serde(tag = "type", rename_all = "SCREAMING_SNAKE_CASE")]
pub enum PushNotification {
    Changed {
        replica: &'static str,
        #[serde(rename = "docId", skip_serializing_if = "Option::is_none")]
        doc_id: Option<Uuid>,
    },
    AssetReady {
        hash: AssetHash,
    },
}

pub struct EventHub {
    user_channels: Mutex<HashMap<Uuid, broadcast::Sender<PushNotification>>>,
    session_revocations: broadcast::Sender<Uuid>,
}

impl Default for EventHub {
    fn default() -> Self {
        Self::new()
    }
}

impl EventHub {
    pub fn new() -> Self {
        let (session_revocations, _) = broadcast::channel(256);
        Self {
            user_channels: Mutex::new(HashMap::new()),
            session_revocations,
        }
    }

    pub fn subscribe_user(&self, user_id: Uuid) -> broadcast::Receiver<PushNotification> {
        let mut guard = self.user_channels.lock().unwrap();
        if let Some(tx) = guard.get(&user_id) {
            return tx.subscribe();
        }
        let (tx, rx) = broadcast::channel(256);
        guard.insert(user_id, tx);
        rx
    }

    pub fn subscribe_revocations(&self) -> broadcast::Receiver<Uuid> {
        self.session_revocations.subscribe()
    }

    pub fn notify_workspace_changed(&self, user_id: Uuid) {
        self.send(
            user_id,
            PushNotification::Changed {
                replica: "workspace",
                doc_id: None,
            },
        );
    }

    pub fn notify_note_changed(&self, user_id: Uuid, doc_id: Uuid) {
        self.send(
            user_id,
            PushNotification::Changed {
                replica: "note",
                doc_id: Some(doc_id),
            },
        );
    }

    pub fn notify_asset_ready(&self, user_id: Uuid, hash: AssetHash) {
        self.send(user_id, PushNotification::AssetReady { hash });
    }

    pub fn revoke_session(&self, session_id: Uuid) {
        let _ = self.session_revocations.send(session_id);
    }

    fn send(&self, user_id: Uuid, event: PushNotification) {
        let mut guard = self.user_channels.lock().unwrap();
        if let Some(tx) = guard.get(&user_id)
            && tx.send(event).is_err()
        {
            guard.remove(&user_id);
        }
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct WsAuthFrame {
    #[serde(rename = "type")]
    frame_type: String,
    access_token: String,
}

pub async fn ws_handler(
    ws: WebSocketUpgrade,
    headers: HeaderMap,
    State(state): State<Arc<AppState>>,
) -> Response {
    ws.on_upgrade(move |socket| handle_socket(socket, headers, state))
}

async fn handle_socket(mut socket: WebSocket, upgrade_headers: HeaderMap, state: Arc<AppState>) {
    let first_msg = match tokio::time::timeout(AUTH_HANDSHAKE_TIMEOUT, socket.next()).await {
        Ok(Some(Ok(Message::Text(text)))) => text,
        _ => {
            let _ = socket.close().await;
            return;
        }
    };

    let Ok(auth_frame) = serde_json::from_str::<WsAuthFrame>(&first_msg) else {
        let _ = socket.close().await;
        return;
    };
    if auth_frame.frame_type != "AUTH" || auth_frame.access_token.is_empty() {
        let _ = socket.close().await;
        return;
    }

    let now = Utc::now();
    let token_hash = hash_token(&auth_frame.access_token);
    let Ok(Some(authed)) = state.store.authenticate_token(&token_hash, now).await else {
        let _ = socket.close().await;
        return;
    };

    let header_check = match authed.delivery {
        CredentialDelivery::Cookie => {
            verify_cookie_mode_origin(&upgrade_headers, &state.config.web_origin)
        }
        CredentialDelivery::Token => verify_token_mode_headers(&upgrade_headers),
    };
    if header_check.is_err() {
        let _ = socket.close().await;
        return;
    }

    let remaining_ms = (authed.token_expires_at - Utc::now())
        .num_milliseconds()
        .max(1) as u64;
    let expiry_sleep = tokio::time::sleep(Duration::from_millis(remaining_ms));
    tokio::pin!(expiry_sleep);

    let mut user_rx = state.events.subscribe_user(authed.user_id);
    let mut revoke_rx = state.events.subscribe_revocations();

    loop {
        tokio::select! {
            _ = &mut expiry_sleep => {
                let _ = socket.close().await;
                break;
            }
            revoked = revoke_rx.recv() => {
                match revoked {
                    Ok(sid) if sid == authed.session_id => {
                        let _ = socket.close().await;
                        break;
                    }
                    Err(broadcast::error::RecvError::Closed) => break,
                    _ => {}
                }
            }
            notification = user_rx.recv() => {
                match notification {
                    Ok(event) => {
                        let Ok(payload) = serde_json::to_string(&event) else {
                            continue;
                        };
                        if socket.send(Message::Text(payload.into())).await.is_err() {
                            break;
                        }
                    }
                    Err(broadcast::error::RecvError::Lagged(_)) => continue,
                    Err(broadcast::error::RecvError::Closed) => break,
                }
            }
            incoming = socket.next() => {
                match incoming {
                    Some(Ok(Message::Ping(data))) => {
                        if socket.send(Message::Pong(data)).await.is_err() {
                            break;
                        }
                    }
                    Some(Ok(Message::Pong(_))) => {}
                    Some(Ok(Message::Close(_))) | Some(Err(_)) | None => break,
                    Some(Ok(_)) => {}
                }
            }
        }
    }
}
