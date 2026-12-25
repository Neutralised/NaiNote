//! Cloud export HTTP contracts against PostgreSQL and S3.

mod common;

use chrono::Utc;
use common::{TestApp, run_test};
use reqwest::{Response, StatusCode};
use serde_json::{Value, json};
use shared_core::{AssetHash, NoteDoc, Uuid, WorkspaceReplica};

async fn account(app: &TestApp, email: &str) -> (Uuid, String) {
    app.create_user(email, "password", 64 * 1024 * 1024).await;
    let (id, token, _) = app.login_native(email, "password").await;
    (id, token)
}

async fn register_note(app: &TestApp, token: &str, doc_id: Uuid) -> WorkspaceReplica {
    let snapshot = app
        .client
        .get(format!("{}/workspace/snapshot", app.base_url))
        .bearer_auth(token)
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .bytes()
        .await
        .unwrap();
    let mut workspace = WorkspaceReplica::from_snapshot(&snapshot).unwrap();
    let before = workspace.version();
    workspace.create_note(None, doc_id, "采样定理").unwrap();
    app.push_bytes(
        token,
        "/workspace/push",
        &workspace.updates_since(&before).unwrap(),
    )
    .await;
    workspace
}

async fn status(app: &TestApp, token: &str, job_id: Uuid) -> Response {
    app.client
        .get(format!("{}/exports/{job_id}", app.base_url))
        .bearer_auth(token)
        .send()
        .await
        .unwrap()
}

#[tokio::test]
async fn only_the_owner_can_read_result_metadata_and_failure_codes() {
    run_test(|app| async move {
        let (user, token) = account(&app, "owner@example.com").await;
        let (_, other) = account(&app, "other@example.com").await;
        let doc_id = NoteDoc::new().unwrap().id();
        register_note(&app, &token, doc_id).await;
        let completed = Uuid::now_v7();
        let failed = Uuid::now_v7();
        let hash = AssetHash::digest(b"archive");
        let expires_at = Utc::now() + chrono::Duration::hours(2);
        // Seed terminal results as they would be published by the renderer.
        sqlx::query(
            "INSERT INTO exports (id, user_id, doc_id, format, status, deadline, object_key,
                                  size_bytes, sha256, expires_at, error_code)
             VALUES ($1, $2, $3, 'markdown_zip', 'completed', now(), 'private/key', 7, $4, $5, NULL),
                    ($6, $2, $3, 'pdf', 'failed', now(), NULL, NULL, NULL, NULL, 'RENDER_FAILED')",
        )
        .bind(completed).bind(user).bind(doc_id).bind(hash.as_bytes().as_slice())
        .bind(expires_at).bind(failed).execute(app.state.store.pool()).await.unwrap();

        assert_eq!(status(&app, &other, completed).await.status(), StatusCode::NOT_FOUND);
        assert_eq!(status(&app, &token, Uuid::now_v7()).await.status(), StatusCode::NOT_FOUND);
        assert_eq!(status(&app, "invalid", completed).await.status(), StatusCode::UNAUTHORIZED);
        let response = status(&app, &token, completed).await;
        assert_eq!(response.status(), StatusCode::OK);
        assert_eq!(response.json::<Value>().await.unwrap(), json!({
            "jobId": completed, "format": "markdown_zip", "status": "completed",
            "size": 7, "hash": hash, "mediaType": "application/zip",
            "expiresAt": expires_at.timestamp_millis(),
        }));
        assert_eq!(status(&app, &token, failed).await.json::<Value>().await.unwrap(), json!({
            "jobId": failed, "format": "pdf", "status": "failed", "errorCode": "RENDER_FAILED",
        }));
    }).await;
}
