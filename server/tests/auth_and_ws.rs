//! Integration tests for `/api/v1/auth/*`, browser/native credential mode isolation,
//! account boundary isolation, `/ws/v1` WebSocket notification & revocation lifecycle,
//! and periodic maintenance pruning of revoked and expired `sessions`.

mod common;

use std::time::Duration;

use chrono::Utc;
use common::{TestApp, run_test};
use futures_util::StreamExt;
use reqwest::StatusCode;
use serde_json::{Value as JsonValue, json};
use server::service::workers::run_maintenance_cycle;
use shared_core::{Uuid, WorkspaceReplica};
use tokio_tungstenite::tungstenite::Message as WsMessage;

#[tokio::test]
async fn cookie_and_token_modes_enforce_origin_and_header_isolation() {
    run_test(|app| async move {
        let alice_id = app
            .create_user(
                "alice@example.com",
                "correct-horse-battery",
                64 * 1024 * 1024,
            )
            .await;
        let _bob_id = app
            .create_user("bob@example.com", "staple-hunter-42", 64 * 1024 * 1024)
            .await;

        let missing_origin = app
            .client
            .post(format!("{}/auth/login", app.base_url))
            .json(&json!({
                "email": "alice@example.com",
                "password": "correct-horse-battery",
                "deviceName": "Web Tab",
                "credentialDelivery": "cookie"
            }))
            .send()
            .await
            .unwrap();
        assert_eq!(missing_origin.status(), StatusCode::FORBIDDEN);

        let wrong_origin = app
            .client
            .post(format!("{}/auth/login", app.base_url))
            .header("Origin", "https://evil.example")
            .json(&json!({
                "email": "alice@example.com",
                "password": "correct-horse-battery",
                "deviceName": "Web Tab",
                "credentialDelivery": "cookie"
            }))
            .send()
            .await
            .unwrap();
        assert_eq!(wrong_origin.status(), StatusCode::FORBIDDEN);

        let spoofed_token_login = app
            .client
            .post(format!("{}/auth/login", app.base_url))
            .header("Sec-Fetch-Mode", "cors")
            .json(&json!({
                "email": "alice@example.com",
                "password": "correct-horse-battery",
                "deviceName": "Spoofed Web Script",
                "credentialDelivery": "token"
            }))
            .send()
            .await
            .unwrap();
        assert_eq!(spoofed_token_login.status(), StatusCode::FORBIDDEN);

        let cookie_login = app
            .client
            .post(format!("{}/auth/login", app.base_url))
            .header("Origin", &app.state.config.web_origin)
            .json(&json!({
                "email": "alice@example.com",
                "password": "correct-horse-battery",
                "deviceName": "Firefox Linux",
                "credentialDelivery": "cookie"
            }))
            .send()
            .await
            .unwrap();
        assert_eq!(cookie_login.status(), StatusCode::OK);
        let set_cookie = cookie_login
            .headers()
            .get("set-cookie")
            .unwrap()
            .to_str()
            .unwrap()
            .to_owned();
        assert!(set_cookie.contains("HttpOnly"));
        assert!(set_cookie.contains("SameSite=Strict"));
        assert!(set_cookie.contains("Path=/api/v1/auth"));
        let cookie_pair = set_cookie.split(';').next().unwrap().to_owned();

        let cookie_body: JsonValue = cookie_login.json().await.unwrap();
        assert_eq!(
            serde_json::from_value::<Uuid>(cookie_body["userId"].clone()).unwrap(),
            alice_id
        );
        assert!(cookie_body.get("refreshToken").is_none());

        let (_, alice_native_access, alice_refresh) = app
            .login_native("alice@example.com", "correct-horse-battery")
            .await;
        let mixed = app
            .client
            .post(format!("{}/auth/refresh", app.base_url))
            .header("Origin", &app.state.config.web_origin)
            .header("Cookie", &cookie_pair)
            .json(&json!({ "refreshToken": alice_refresh }))
            .send()
            .await
            .unwrap();
        assert_eq!(mixed.status(), StatusCode::BAD_REQUEST);
        assert_eq!(
            mixed.json::<JsonValue>().await.unwrap()["code"],
            "INVALID_DATA"
        );

        let ws_snap = app
            .client
            .get(format!("{}/workspace/snapshot", app.base_url))
            .bearer_auth(&alice_native_access)
            .send()
            .await
            .unwrap()
            .bytes()
            .await
            .unwrap();
        let mut alice_ws = WorkspaceReplica::from_snapshot(&ws_snap).unwrap();
        let before = alice_ws.version();
        let secret_doc_id = Uuid::now_v7();
        alice_ws
            .create_note(None, secret_doc_id, "Alice Private Note")
            .unwrap();
        app.push_bytes(
            &alice_native_access,
            "/workspace/push",
            &alice_ws.updates_since(&before).unwrap(),
        )
        .await;

        let (_, bob_access, _) = app
            .login_native("bob@example.com", "staple-hunter-42")
            .await;
        let bob_probe = app
            .client
            .get(format!("{}/docs/{secret_doc_id}/version", app.base_url))
            .bearer_auth(&bob_access)
            .send()
            .await
            .unwrap();
        assert_eq!(bob_probe.status(), StatusCode::NOT_FOUND);
    })
    .await;
}

#[tokio::test]
async fn parallel_refresh_preserves_inflight_tokens_logout_closes_ws_and_maintenance_prunes_sessions()
 {
    run_test(|app| async move {
        app.create_user("ws@example.com", "password-123", 64 * 1024 * 1024)
            .await;
        let (_, access_1, refresh) = app.login_native("ws@example.com", "password-123").await;
        let mut ws = app.connect_ws_native(&access_1).await;

        let (r1, r2) = tokio::join!(
            app.client
                .post(format!("{}/auth/refresh", app.base_url))
                .json(&json!({ "refreshToken": refresh }))
                .send(),
            app.client
                .post(format!("{}/auth/refresh", app.base_url))
                .json(&json!({ "refreshToken": refresh }))
                .send()
        );
        let r1 = r1.unwrap();
        let r2 = r2.unwrap();
        assert_eq!(r1.status(), StatusCode::OK);
        assert_eq!(r2.status(), StatusCode::OK);
        let access_2 = r1.json::<JsonValue>().await.unwrap()["accessToken"]
            .as_str()
            .unwrap()
            .to_owned();

        assert_eq!(
            app.client
                .get(format!("{}/users/me/quota", app.base_url))
                .bearer_auth(&access_1)
                .send()
                .await
                .unwrap()
                .status(),
            StatusCode::OK
        );

        let snap = app
            .client
            .get(format!("{}/workspace/snapshot", app.base_url))
            .bearer_auth(&access_2)
            .send()
            .await
            .unwrap()
            .bytes()
            .await
            .unwrap();
        let mut ws_doc = WorkspaceReplica::from_snapshot(&snap).unwrap();
        let before = ws_doc.version();
        ws_doc.create_folder(None, "Lectures").unwrap();
        app.push_bytes(
            &access_2,
            "/workspace/push",
            &ws_doc.updates_since(&before).unwrap(),
        )
        .await;

        let event = TestApp::recv_ws_json(&mut ws).await;
        assert_eq!(event["type"], "CHANGED");
        assert_eq!(event["replica"], "workspace");

        let logout_resp = app
            .client
            .post(format!("{}/auth/logout", app.base_url))
            .json(&json!({ "refreshToken": refresh }))
            .send()
            .await
            .unwrap();
        assert_eq!(logout_resp.status(), StatusCode::NO_CONTENT);

        for tok in [&access_1, &access_2] {
            let after_logout = app
                .client
                .get(format!("{}/users/me/quota", app.base_url))
                .bearer_auth(tok)
                .send()
                .await
                .unwrap();
            assert_eq!(after_logout.status(), StatusCode::UNAUTHORIZED);
        }

        let close_msg = tokio::time::timeout(Duration::from_secs(5), ws.next())
            .await
            .expect("WebSocket should close promptly on session logout");
        assert!(
            matches!(
                close_msg,
                Some(Ok(WsMessage::Close(_))) | None | Some(Err(_))
            ),
            "expected WebSocket close after logout, got {close_msg:?}"
        );

        // Maintenance prunes the revoked session row from `sessions`!
        run_maintenance_cycle(&app.state, Utc::now()).await;
        let (remaining_sessions,): (i64,) = sqlx::query_as("SELECT COUNT(*) FROM sessions")
            .fetch_one(app.state.store.pool())
            .await
            .unwrap();
        assert_eq!(
            remaining_sessions, 0,
            "revoked sessions must be pruned by periodic maintenance"
        );
    })
    .await;
}

#[tokio::test]
async fn registration_initializes_one_workspace_and_signs_in_in_the_requested_mode() {
    run_test(check_registration).await;
}

async fn check_registration(app: std::sync::Arc<TestApp>) {
    let endpoint = format!("{}/auth/register", app.base_url);
    for (content_type, payload, status) in [
        (
            "text/plain",
            "{}".into(),
            StatusCode::UNSUPPORTED_MEDIA_TYPE,
        ),
        (
            "application/json",
            " ".repeat(16385),
            StatusCode::PAYLOAD_TOO_LARGE,
        ),
        ("application/json", "{".into(), StatusCode::BAD_REQUEST),
        ("application/json", "{}".into(), StatusCode::BAD_REQUEST),
    ] {
        let response = app
            .client
            .post(&endpoint)
            .header("Content-Type", content_type)
            .body(payload)
            .send()
            .await
            .unwrap();
        assert_eq!(response.status(), status);
        if status == StatusCode::BAD_REQUEST {
            assert_eq!(
                response.json::<JsonValue>().await.unwrap()["code"],
                "INVALID_DATA"
            );
        }
    }
    let register = |email: &str, password: &str, delivery: &str| {
        let body = json!({
            "email": email,
            "password": password,
            "deviceName": "test",
            "credentialDelivery": delivery,
            "quotaBytes": 123
        });
        app.client.post(&endpoint).json(&body)
    };
    let email = "用户@example.org";
    let password = "valid password";
    for (address, secret) in [
        ("bad", password),
        (email, "short"),
        (email, "        "),
        (email, &"字".repeat(129)),
    ] {
        let response = register(address, secret, "token").send().await.unwrap();
        assert_eq!(response.status(), StatusCode::BAD_REQUEST);
    }
    for request in [
        register(email, password, "cookie"),
        register(email, password, "token").header("Origin", &app.state.config.web_origin),
    ] {
        assert_eq!(
            request.send().await.unwrap().status(),
            StatusCode::FORBIDDEN
        );
    }
    let native = register(email, password, "token").send().await.unwrap();
    assert_eq!(native.status(), StatusCode::CREATED);
    assert!(!native.headers().contains_key("set-cookie"));
    let body = native.json::<JsonValue>().await.unwrap();
    assert!(body["refreshToken"].is_string());
    let access = body["accessToken"].as_str().unwrap();
    let quota = app
        .client
        .get(format!("{}/users/me/quota", app.base_url))
        .bearer_auth(access)
        .send()
        .await
        .unwrap()
        .json::<JsonValue>()
        .await
        .unwrap();
    assert_eq!(quota["quotaBytes"], 2_147_483_648_i64);
    let snapshot = |token: &str| {
        app.client
            .get(format!("{}/workspace/snapshot", app.base_url))
            .bearer_auth(token)
            .send()
    };
    let mut workspace =
        WorkspaceReplica::from_snapshot(&snapshot(access).await.unwrap().bytes().await.unwrap())
            .unwrap();
    let before = workspace.version();
    workspace.create_folder(None, "keep me").unwrap();
    app.push_bytes(
        access,
        "/workspace/push",
        &workspace.updates_since(&before).unwrap(),
    )
    .await;
    let conflict = register(&format!(" {email} "), "a new password", "token")
        .send()
        .await
        .unwrap();
    assert_eq!(conflict.status(), StatusCode::CONFLICT);
    assert_eq!(
        conflict.json::<JsonValue>().await.unwrap()["code"],
        "EMAIL_TAKEN"
    );
    let (id, next, _) = app.login_native(email, password).await;
    assert_eq!(body["userId"], id.to_string());
    let restored =
        WorkspaceReplica::from_snapshot(&snapshot(&next).await.unwrap().bytes().await.unwrap())
            .unwrap();
    assert_eq!(workspace.version(), restored.version());
    let browser = register("web@example.com", password, "cookie")
        .header("Origin", &app.state.config.web_origin)
        .send()
        .await
        .unwrap();
    assert_eq!(browser.status(), StatusCode::CREATED);
    let cookie = browser.headers()["set-cookie"].to_str().unwrap().to_owned();
    assert!(cookie.contains("HttpOnly"));
    let browser = browser.json::<JsonValue>().await.unwrap();
    assert!(browser.get("refreshToken").is_none());
    let post = |action: &str| {
        app.client
            .post(format!("{}/auth/{action}", app.base_url))
            .header("Origin", &app.state.config.web_origin)
            .header("Cookie", cookie.split(';').next().unwrap())
    };
    // A stale tab cannot log out the new owner of the shared cookie.
    let stale = post("logout")
        .json(&json!({"expectedUserId":id}))
        .send()
        .await
        .unwrap();
    assert_eq!(stale.status(), StatusCode::UNAUTHORIZED);
    assert!(!stale.headers().contains_key("set-cookie"));
    let refreshed = post("refresh")
        .send()
        .await
        .unwrap()
        .json::<JsonValue>()
        .await
        .unwrap();
    assert_eq!(refreshed["userId"], browser["userId"]);
}
