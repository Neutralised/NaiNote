use crate::common::TestApp;
use reqwest::{Response, StatusCode};
use serde_json::{Value, json};
use server::service::exports::{Exporter, run_export_once};
use shared_core::{AssetHash, NoteDoc, Uuid, WorkspaceReplica};
pub async fn account(app: &TestApp, email: &str) -> (Uuid, String) {
    app.create_user(email, "password", 64 * 1024 * 1024).await;
    let (id, token, _) = app.login_native(email, "password").await;
    (id, token)
}

pub async fn register_note(app: &TestApp, token: &str, doc_id: Uuid) -> WorkspaceReplica {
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

pub async fn status(app: &TestApp, token: &str, job_id: Uuid) -> Response {
    app.client
        .get(format!("{}/exports/{job_id}", app.base_url))
        .bearer_auth(token)
        .send()
        .await
        .unwrap()
}

pub async fn push_note(app: &TestApp, token: &str, note: &NoteDoc) -> shared_core::WireVersion {
    push_replica(app, token, note.replica()).await
}
pub async fn push_replica(
    app: &TestApp,
    token: &str,
    note: &shared_core::NoteReplica,
) -> shared_core::WireVersion {
    app.push_bytes(
        token,
        &format!("/docs/{}/push", note.id()),
        &note
            .updates_since(&shared_core::VersionVector::new())
            .unwrap(),
    )
    .await
}

pub async fn submit(app: &TestApp, token: &str, doc_id: Uuid, body: &Value) -> Response {
    app.client
        .post(format!("{}/docs/{doc_id}/exports", app.base_url))
        .bearer_auth(token)
        .json(body)
        .send()
        .await
        .unwrap()
}

pub async fn accepted(response: Response) -> Uuid {
    let http_status = response.status();
    let body = response.json::<Value>().await.unwrap();
    assert_eq!(http_status, StatusCode::ACCEPTED, "{body}");
    let id: Uuid = serde_json::from_value(body["jobId"].clone()).unwrap();
    shared_core::require_v7(id).unwrap()
}

pub async fn assert_error(response: Response, expected: StatusCode, code: &str) -> Value {
    let http_status = response.status();
    let body = response.json::<Value>().await.unwrap();
    assert_eq!(http_status, expected, "{body}");
    assert_eq!(body["code"], code, "{body}");
    body
}

pub async fn file(app: &TestApp, token: &str, job: Uuid) -> Response {
    app.client
        .get(format!("{}/exports/{job}/file", app.base_url))
        .bearer_auth(token)
        .send()
        .await
        .unwrap()
}

pub async fn download_export(
    app: &TestApp,
    token: &str,
    id: Uuid,
    version: &shared_core::WireVersion,
    renderer: &impl Exporter,
) -> bytes::Bytes {
    let body = json!({"requestId":Uuid::now_v7(),"version":version,"format":renderer.format()});
    let job = accepted(submit(app, token, id, &body).await).await;
    assert!(run_export_once(&app.state, renderer).await.unwrap());
    let status = status(app, token, job).await.json::<Value>().await.unwrap();
    assert_eq!(status["status"], "completed", "{status}");
    let result = file(app, token, job)
        .await
        .error_for_status()
        .unwrap()
        .json::<Value>()
        .await
        .unwrap();
    let bytes = app
        .client
        .get(result["url"].as_str().unwrap())
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .bytes()
        .await
        .unwrap();
    assert_eq!(result["hash"], json!(AssetHash::digest(&bytes)));
    bytes
}

pub async fn markdown_package(
    app: &TestApp,
    token: &str,
    note: &shared_core::NoteReplica,
) -> (
    zip::ZipArchive<std::io::Cursor<bytes::Bytes>>,
    String,
    Value,
    shared_core::WireVersion,
) {
    use std::io::Read;
    register_note(app, token, note.id()).await;
    let version = push_replica(app, token, note).await;
    let bytes = download_export(
        app,
        token,
        note.id(),
        &version,
        &server::service::exports::MarkdownZip,
    )
    .await;
    let mut archive = zip::ZipArchive::new(std::io::Cursor::new(bytes)).unwrap();
    let mut index = String::new();
    archive
        .by_name("index.md")
        .unwrap()
        .read_to_string(&mut index)
        .unwrap();
    let manifest: Value =
        serde_json::from_reader(archive.by_name("manifest.json").unwrap()).unwrap();
    use pulldown_cmark::{Event, Options, Parser, Tag};
    for event in Parser::new_ext(&index, Options::ENABLE_TABLES) {
        let Event::Start(Tag::Link { dest_url, .. } | Tag::Image { dest_url, .. }) = event else {
            continue;
        };
        let path = dest_url.as_ref();
        if path.starts_with("assets/") {
            assert!(archive.by_name(path).is_ok(), "missing {path}");
        }
    }
    assert_eq!(manifest["docId"], json!(note.id()));
    assert_eq!(manifest["version"], json!(version));
    assert_eq!(manifest["title"], "采样定理");
    assert_eq!(manifest["unsyncedLocalEdits"], false);
    (archive, index, manifest, version)
}
