//! Cloud export HTTP contracts against PostgreSQL and S3.

mod common;

use chrono::Utc;
use common::{TestApp, run_test};
use reqwest::{Response, StatusCode};
use serde_json::{Value, json};
use server::object_store::ObjectStore;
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
             VALUES ($1, $2, $3, 'markdown_zip', 'completed', now(),
                     'private/key', 7, $4, $5, NULL),
                    ($6, $2, $3, 'pdf', 'failed', now(), NULL, NULL, NULL, NULL, 'RENDER_FAILED')",
        )
        .bind(completed)
        .bind(user)
        .bind(doc_id)
        .bind(hash.as_bytes().as_slice())
        .bind(expires_at)
        .bind(failed)
        .execute(app.state.store.pool())
        .await
        .unwrap();

        assert_eq!(
            status(&app, &other, completed).await.status(),
            StatusCode::NOT_FOUND
        );
        assert_eq!(
            status(&app, &token, Uuid::now_v7()).await.status(),
            StatusCode::NOT_FOUND
        );
        assert_eq!(
            status(&app, "invalid", completed).await.status(),
            StatusCode::UNAUTHORIZED
        );
        let response = status(&app, &token, completed).await;
        assert_eq!(response.status(), StatusCode::OK);
        assert_eq!(
            response.json::<Value>().await.unwrap(),
            json!({
                "jobId": completed, "format": "markdown_zip", "status": "completed",
                "size": 7, "hash": hash, "mediaType": "application/zip",
                "expiresAt": expires_at.timestamp_millis(),
            })
        );
        assert_eq!(
            status(&app, &token, failed)
                .await
                .json::<Value>()
                .await
                .unwrap(),
            json!({
                "jobId": failed, "format": "pdf", "status": "failed", "errorCode": "RENDER_FAILED",
            })
        );
    })
    .await;
}

#[tokio::test]
async fn expiring_a_completed_export_removes_only_the_file_and_keeps_its_metadata() {
    run_test(|app| async move {
        let (user, token) = account(&app, "expiry@example.com").await;
        let id = NoteDoc::new().unwrap().id();
        register_note(&app, &token, id).await;
        let store = &app.state.store;
        let job = Uuid::now_v7();
        let key = format!("exports/{user}/{job}/{}", Uuid::now_v7());
        let pdf = common::reference_pdf_bytes();
        let size = pdf.len();
        let hash = AssetHash::digest(&pdf);
        app.s3
            .put_object(&key, pdf.into(), "application/pdf")
            .await
            .unwrap();
        sqlx::query(
            "INSERT INTO exports (id, user_id, doc_id, format, status, deadline,
                                  object_key, size_bytes, sha256, expires_at)
             VALUES ($1, $2, $3, 'pdf', 'completed', now(), $4, $5, $6, now() + interval '1 hour')",
        )
        .bind(job)
        .bind(user)
        .bind(id)
        .bind(&key)
        .bind(size as i64)
        .bind(hash.as_bytes().as_slice())
        .execute(store.pool())
        .await
        .unwrap();

        store.run_periodic_maintenance(Utc::now(), 1).await.unwrap();
        assert!(store.is_protected_object_key(&key).await.unwrap());
        let expiry: chrono::DateTime<Utc> = sqlx::query_scalar(
            "UPDATE exports SET expires_at = now() WHERE id = $1 RETURNING expires_at",
        )
        .bind(job)
        .fetch_one(store.pool())
        .await
        .unwrap();
        assert_error(
            file(&app, &token, job).await,
            StatusCode::GONE,
            "EXPORT_UNAVAILABLE",
        )
        .await;
        store.run_periodic_maintenance(Utc::now(), 1).await.unwrap();
        assert_error(
            file(&app, &token, job).await,
            StatusCode::GONE,
            "EXPORT_UNAVAILABLE",
        )
        .await;
        assert!(!store.is_protected_object_key(&key).await.unwrap());
        common::wait_until(std::time::Duration::from_secs(5), || async {
            app.s3.head_object(&key).await.unwrap().is_none()
        })
        .await;
        let result = status(&app, &token, job)
            .await
            .json::<Value>()
            .await
            .unwrap();
        assert_eq!(
            result,
            json!({
                "jobId": job, "format": "pdf", "status": "completed",
                "size": size, "hash": hash, "mediaType": "application/pdf",
                "expiresAt": expiry.timestamp_millis(),
            })
        );
    })
    .await;
}

async fn push_note(app: &TestApp, token: &str, note: &NoteDoc) -> shared_core::WireVersion {
    push_replica(app, token, note.replica()).await
}
async fn push_replica(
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

async fn submit(app: &TestApp, token: &str, doc_id: Uuid, body: &Value) -> Response {
    app.client
        .post(format!("{}/docs/{doc_id}/exports", app.base_url))
        .bearer_auth(token)
        .json(body)
        .send()
        .await
        .unwrap()
}

async fn accepted(response: Response) -> Uuid {
    let http_status = response.status();
    let body = response.json::<Value>().await.unwrap();
    assert_eq!(http_status, StatusCode::ACCEPTED, "{body}");
    let id: Uuid = serde_json::from_value(body["jobId"].clone()).unwrap();
    shared_core::require_v7(id).unwrap()
}

async fn assert_error(response: Response, expected: StatusCode, code: &str) -> Value {
    let http_status = response.status();
    let body = response.json::<Value>().await.unwrap();
    assert_eq!(http_status, expected, "{body}");
    assert_eq!(body["code"], code, "{body}");
    body
}

#[tokio::test]
async fn concurrent_retries_freeze_one_version_and_survive_edits_and_renames() {
    run_test(|app| async move {
        let (_, token) = account(&app, "author@example.com").await;
        let mut note = NoteDoc::new().unwrap();
        let id = note.id();
        let mut ws = register_note(&app, &token, id).await;
        let version = push_note(&app, &token, &note).await;
        let body = json!({"requestId":"one-click", "version":version, "format":"pdf"});
        let replies =
            futures_util::future::join_all((0..8).map(|_| submit(&app, &token, id, &body))).await;
        let mut replies = replies.into_iter();
        let job = accepted(replies.next().unwrap()).await;
        for reply in replies {
            assert_eq!(accepted(reply).await, job);
        }
        assert_eq!(
            status(&app, &token, job)
                .await
                .json::<Value>()
                .await
                .unwrap(),
            json!({"jobId":job, "status":"queued", "format":"pdf"})
        );

        let before = ws.version();
        ws.rename(id, "新标题").unwrap();
        app.push_bytes(
            &token,
            "/workspace/push",
            &ws.updates_since(&before).unwrap(),
        )
        .await;
        note.add_page(Default::default()).unwrap();
        let next = push_note(&app, &token, &note).await;
        let mut replay = body.clone();
        replay["version"]["0"] = json!("0");
        assert_eq!(accepted(submit(&app, &token, id, &replay).await).await, job);
        for (target, changed) in [
            (
                id,
                json!({"requestId":"one-click", "version":next, "format":"pdf"}),
            ),
            (
                id,
                json!({"requestId":"one-click", "version":version, "format":"markdown_zip"}),
            ),
            (Uuid::now_v7(), body.clone()),
        ] {
            assert_error(
                submit(&app, &token, target, &changed).await,
                StatusCode::CONFLICT,
                "REQUEST_ID_CONFLICT",
            )
            .await;
        }
        let mut stale = body.clone();
        stale["requestId"] = json!("new-click");
        assert_error(
            submit(&app, &token, id, &stale).await,
            StatusCode::CONFLICT,
            "VERSION_CHANGED",
        )
        .await;

        // Reopen the durable renderer input after the live document has advanced.
        let (title, snapshot): (String, Vec<u8>) =
            sqlx::query_as("SELECT title, snapshot FROM exports WHERE id = $1")
                .bind(job)
                .fetch_one(app.state.store.pool())
                .await
                .unwrap();
        let frozen = NoteDoc::from_snapshot(&snapshot).unwrap();
        assert_eq!(title, "采样定理");
        assert_eq!(frozen.id(), id);
        assert_eq!(
            shared_core::WireVersion::from_vv(&frozen.version()).unwrap(),
            version
        );
    })
    .await;
}

#[tokio::test]
async fn reject_malformed_or_unavailable_notes_before_enqueue() {
    run_test(|app| async move {
        let (_, token) = account(&app, "input@example.com").await;
        let (_, other) = account(&app, "separate@example.com").await;
        let id = NoteDoc::new().unwrap().id();
        register_note(&app, &token, id).await;
        let body = json!({"requestId":"start", "version":{}, "format":"pdf"});
        assert_error(
            submit(&app, &token, id, &body).await,
            StatusCode::CONFLICT,
            "DOC_NOT_INITIALIZED",
        )
        .await;
        assert_error(
            submit(&app, &other, id, &body).await,
            StatusCode::NOT_FOUND,
            "NOT_FOUND",
        )
        .await;
        assert_error(
            submit(&app, "invalid", id, &body).await,
            StatusCode::UNAUTHORIZED,
            "UNAUTHORIZED",
        )
        .await;
        for invalid in [
            json!({"requestId":"   ", "version":{}, "format":"pdf"}),
            json!({"requestId":"bad\0id", "version":{}, "format":"pdf"}),
            json!({"requestId":"start", "version":{}, "format":"zip"}),
            json!({"requestId":"start", "version":{"1":5}, "format":"pdf"}),
            json!({"requestId":"start", "format":"pdf"}),
        ] {
            assert_error(
                submit(&app, &token, id, &invalid).await,
                StatusCode::BAD_REQUEST,
                "INVALID_DATA",
            )
            .await;
        }
    })
    .await;
}

#[tokio::test]
async fn export_json_distinguishes_invalid_data_from_media_type_and_accepts_extensions() {
    run_test(|app| async move {
        let (_, token) = account(&app, "json@example.com").await;
        let note = NoteDoc::new().unwrap();
        let id = note.id();
        register_note(&app, &token, id).await;
        let version = push_note(&app, &token, &note).await;
        let body = json!({"requestId":"json", "version":version, "format":"pdf"});
        let post = || {
            app.client
                .post(format!("{}/docs/{id}/exports", app.base_url))
                .bearer_auth(&token)
        };
        let wrong_type = post()
            .header("content-type", "text/plain")
            .body(body.to_string())
            .send()
            .await
            .unwrap();
        assert_eq!(wrong_type.status(), StatusCode::UNSUPPORTED_MEDIA_TYPE);
        let malformed = post()
            .header("content-type", "application/json")
            .body("{")
            .send()
            .await
            .unwrap();
        assert_error(malformed, StatusCode::BAD_REQUEST, "INVALID_DATA").await;
        let mut extended = body.clone();
        extended["extraField"] = json!(true);
        let job = accepted(submit(&app, &token, id, &extended).await).await;
        assert_eq!(accepted(submit(&app, &token, id, &body).await).await, job);
    })
    .await;
}

#[tokio::test]
async fn missing_visible_original_is_retryable_and_hidden_only_pages_need_no_upload() {
    run_test(|app| async move {
        let (_, token) = account(&app, "assets@example.com").await;
        let mut note = NoteDoc::new().unwrap();
        let id = note.id();
        register_note(&app, &token, id).await;
        let pdf = common::reference_pdf_bytes();
        let hash = AssetHash::digest(&pdf);
        let mut pages = shared_core::inspect_pdf(hash, &pdf).unwrap();
        let first = note
            .add_page(shared_core::PageKind::Pdf(pages.remove(0)))
            .unwrap();
        let second = note
            .add_page(shared_core::PageKind::Pdf(pages.remove(0)))
            .unwrap();
        let version = push_note(&app, &token, &note).await;
        let mut body =
            json!({"requestId":"upload-later", "version":version, "format":"markdown_zip"});
        let error = assert_error(
            submit(&app, &token, id, &body).await,
            StatusCode::CONFLICT,
            "MISSING_ASSETS",
        )
        .await;
        assert_eq!(error["missing"], json!([hash]));
        note.delete_page(first).unwrap();
        note.delete_page(second).unwrap();
        let hidden_version = push_note(&app, &token, &note).await;
        let hidden_body =
            json!({"requestId":"hidden-only", "version":hidden_version, "format":"pdf"});
        accepted(submit(&app, &token, id, &hidden_body).await).await;
        note.restore_page(first).unwrap();
        note.restore_page(second).unwrap();
        body["version"] = json!(push_note(&app, &token, &note).await);
        let error = assert_error(
            submit(&app, &token, id, &body).await,
            StatusCode::CONFLICT,
            "MISSING_ASSETS",
        )
        .await;
        assert_eq!(error["missing"], json!([hash]));
        app.upload_complete_asset(&token, shared_core::MediaType::Pdf, &pdf)
            .await;
        let job = accepted(submit(&app, &token, id, &body).await).await;
        assert_eq!(
            status(&app, &token, job)
                .await
                .json::<Value>()
                .await
                .unwrap(),
            json!({"jobId":job, "status":"queued", "format":"markdown_zip"})
        );
    })
    .await;
}

struct PinnedPage {
    user: Uuid,
    token: String,
    workspace: WorkspaceReplica,
    id: Uuid,
    page: Uuid,
    hash: AssetHash,
    job: Uuid,
    body: Value,
    hidden_version: shared_core::WireVersion,
}

/// Submit an export, then remove the PDF from the live note's visible pages.
async fn hide_after_enqueue(app: &TestApp) -> PinnedPage {
    let (user, token) = account(app, "pinned@example.com").await;
    let mut note = NoteDoc::new().unwrap();
    let id = note.id();
    let workspace = register_note(app, &token, id).await;
    let pdf = common::reference_pdf_bytes();
    let hash = AssetHash::digest(&pdf);
    let original = shared_core::inspect_pdf(hash, &pdf).unwrap().remove(0);
    let page = note.add_page(shared_core::PageKind::Pdf(original)).unwrap();
    let version = push_note(app, &token, &note).await;
    app.upload_complete_asset(&token, shared_core::MediaType::Pdf, &pdf)
        .await;
    let body = json!({"requestId":"pin", "version":version, "format":"pdf"});
    let job = accepted(submit(app, &token, id, &body).await).await;
    note.delete_page(page).unwrap();
    let hidden_version = push_note(app, &token, &note).await;
    // Only the export pin should prevent release, even when the database clock
    // used for upload protection is ahead of the application's cleanup clock.
    sqlx::query("UPDATE assets SET protected_until = 'epoch' WHERE user_id = $1 AND hash = $2")
        .bind(user)
        .bind(hash.as_bytes().as_slice())
        .execute(app.state.store.pool())
        .await
        .unwrap();
    PinnedPage {
        user,
        token,
        workspace,
        id,
        page,
        hash,
        job,
        body,
        hidden_version,
    }
}

#[tokio::test]
async fn pinned_assets_block_standalone_deletion_but_allow_account_cascade() {
    run_test(|app| async move {
        let PinnedPage {
            user, hash, job, ..
        } = hide_after_enqueue(&app).await;
        let store = &app.state.store;
        let err = sqlx::query("DELETE FROM assets WHERE user_id = $1 AND hash = $2")
            .bind(user)
            .bind(hash.as_bytes().as_slice())
            .execute(store.pool())
            .await
            .unwrap_err();
        assert!(err.as_database_error().unwrap().is_foreign_key_violation());
        assert!(store.get_asset(user, hash).await.unwrap().is_some());

        sqlx::query("DELETE FROM users WHERE id = $1")
            .bind(user)
            .execute(store.pool())
            .await
            .unwrap();
        assert!(store.get_asset(user, hash).await.unwrap().is_none());
        assert!(matches!(
            store.get_export(user, job).await,
            Err(server::error::ApiError::NotFound)
        ));
    })
    .await;
}

#[tokio::test]
async fn an_export_blocks_release_until_purge_cancels_it_and_deletes_its_output() {
    let mut config = common::default_test_config();
    // Purge starts a new protection period when it removes the last reference.
    config.asset_protection_secs = 0;
    config.max_concurrent_cpu_jobs = 1;
    common::run_test_with_config(config, |app| async move {
        let PinnedPage {
            user,
            token,
            mut workspace,
            id,
            page,
            hash,
            job,
            body,
            hidden_version,
        } = hide_after_enqueue(&app).await;
        let unused = app
            .state
            .store
            .list_unused_assets(user, Utc::now())
            .await
            .unwrap();
        assert!(unused.is_empty());
        let release = app
            .client
            .post(format!("{}/assets/release", app.base_url))
            .bearer_auth(&token)
            .json(&json!({
                "requestId":"release",
                "assets":[{"hash":hash,"hiddenRefs":[{"docId":id,"unitId":page}]}]
            }))
            .send()
            .await
            .unwrap();
        assert_error(release, StatusCode::CONFLICT, "VERSION_CHANGED").await;

        let gate = Arc::new(RenderGate::default());
        let worker = tokio::spawn({
            let state = app.state.clone();
            let stub = Stub {
                hash,
                pause: Some(gate.clone()),
                output: b"cancelled",
            };
            async move { run_export_once(&state, &stub).await.unwrap() }
        });
        wait_status(&app, &token, job, "running").await;
        // Park the renderer in an async wait. Foreground sync and purge must
        // still be able to acquire the only CPU slot.
        tokio::time::timeout(Duration::from_secs(5), gate.waiting.notified())
            .await
            .unwrap();
        // Another attempt has produced an object, but has not published it yet.
        let second = json!({"requestId":"other", "format":"pdf", "version":hidden_version});
        let response =
            tokio::time::timeout(Duration::from_secs(5), submit(&app, &token, id, &second))
                .await
                .expect("async rendering blocked foreground snapshot creation");
        let running = accepted(response).await;
        let key = format!("exports/{user}/{running}/{}", Uuid::now_v7());
        sqlx::query("UPDATE exports SET status = 'running', object_key = $2 WHERE id = $1")
            .bind(running)
            .bind(&key)
            .execute(app.state.store.pool())
            .await
            .unwrap();
        app.s3
            .put_object(
                &key,
                common::reference_pdf_bytes().into(),
                "application/pdf",
            )
            .await
            .unwrap();
        let before = workspace.version();
        workspace.trash_entry(id).unwrap();
        let ws_version = app
            .push_bytes(
                &token,
                "/workspace/push",
                &workspace.updates_since(&before).unwrap(),
            )
            .await;
        assert_eq!(
            status(&app, &token, running)
                .await
                .json::<Value>()
                .await
                .unwrap()["status"],
            "running"
        );
        let purge = app
            .client
            .post(format!("{}/workspace/purge", app.base_url))
            .bearer_auth(&token)
            .json(&json!({
                "requestId":"purge", "targetId":id, "workspaceVersion":ws_version,
                "members":[{"id":id,"kind":"note","parentId":null,"version":hidden_version}]
            }))
            .send()
            .await
            .unwrap();
        assert_eq!(purge.status(), StatusCode::OK);
        gate.resume.notify_one();
        assert!(worker.await.unwrap());
        for cancelled in [job, running] {
            let result = status(&app, &token, cancelled)
                .await
                .json::<Value>()
                .await
                .unwrap();
            assert_eq!(result["status"], "cancelled");
            assert_error(
                file(&app, &token, cancelled).await,
                StatusCode::GONE,
                "EXPORT_UNAVAILABLE",
            )
            .await;
        }
        assert_eq!(accepted(submit(&app, &token, id, &body).await).await, job);
        let fresh = json!({"requestId":"after-purge","version":hidden_version,"format":"pdf"});
        assert_error(
            submit(&app, &token, id, &fresh).await,
            StatusCode::GONE,
            "DOC_PURGED",
        )
        .await;
        app.state
            .store
            .run_periodic_maintenance(Utc::now(), 1)
            .await
            .unwrap();
        assert!(
            app.state
                .store
                .get_asset(user, hash)
                .await
                .unwrap()
                .is_none()
        );
        common::wait_until(std::time::Duration::from_secs(5), || async {
            app.s3.head_object(&key).await.unwrap().is_none()
        })
        .await;
    })
    .await;
}

#[tokio::test]
async fn timed_out_exports_release_originals_and_keep_their_replay_result() {
    let mut config = common::default_test_config();
    config.export_ttl_secs = 0;
    common::run_test_with_config(config, |app| async move {
        let PinnedPage {
            user,
            token,
            job,
            id,
            hash,
            body,
            ..
        } = hide_after_enqueue(&app).await;
        let store = &app.state.store;
        assert!(
            store
                .list_unused_assets(user, Utc::now())
                .await
                .unwrap()
                .is_empty()
        );
        store.run_periodic_maintenance(Utc::now(), 1).await.unwrap();
        let unused = store.list_unused_assets(user, Utc::now()).await.unwrap();
        assert_eq!(unused.len(), 1);
        assert_eq!(unused[0].hash, hash);
        assert_eq!(accepted(submit(&app, &token, id, &body).await).await, job);
        let result = status(&app, &token, job)
            .await
            .json::<Value>()
            .await
            .unwrap();
        assert_eq!(
            result,
            json!({
                "jobId":job, "format":"pdf", "status":"failed", "errorCode":"EXPORT_TIMEOUT"
            })
        );
    })
    .await;
}

/// Hold the replica lock until both HTTP requests are waiting. The edit goes
/// first, so the export must reconcile a change made after its initial read.
async fn submit_during_push(
    app: &TestApp,
    token: &str,
    id: Uuid,
    body: &Value,
    target_doc: Option<Uuid>,
    update: Vec<u8>,
) -> Response {
    let pool = app.state.store.pool();
    let mut gate = pool.begin().await.unwrap();
    sqlx::query("SELECT id FROM replicas WHERE doc_id IS NOT DISTINCT FROM $1 FOR UPDATE")
        .bind(target_doc)
        .fetch_one(&mut *gate)
        .await
        .unwrap();
    let wait_for_blocked = |count: i64| async move {
        common::wait_until(std::time::Duration::from_secs(5), || async {
            sqlx::query_scalar::<_, bool>(
                "SELECT count(*) >= $1 FROM pg_stat_activity
                 WHERE datname = current_database() AND cardinality(pg_blocking_pids(pid)) > 0",
            )
            .bind(count)
            .fetch_one(pool)
            .await
            .unwrap()
        })
        .await;
    };
    let path = target_doc.map_or_else(
        || "/workspace/push".to_owned(),
        |id| format!("/docs/{id}/push"),
    );
    let (_, response, _) = tokio::join!(
        app.push_bytes(token, &path, &update),
        async {
            wait_for_blocked(1).await;
            submit(app, token, id, body).await
        },
        async {
            wait_for_blocked(2).await;
            gate.commit().await.unwrap();
        },
    );
    response
}

#[tokio::test]
async fn edit_during_export_reloads_the_title_but_rejects_a_different_note_version() {
    run_test(|app| async move {
        let (_, token) = account(&app, "race@example.com").await;
        let mut note = NoteDoc::new().unwrap();
        let id = note.id();
        let mut workspace = register_note(&app, &token, id).await;
        let version = push_note(&app, &token, &note).await;
        let mut body = json!({"requestId":"rename", "version":version, "format":"pdf"});
        let before = workspace.version();
        workspace.rename(id, "信号与系统").unwrap();
        let rename = workspace.updates_since(&before).unwrap();
        let response = submit_during_push(&app, &token, id, &body, None, rename).await;
        let job = accepted(response).await;
        let title: String = sqlx::query_scalar("SELECT title FROM exports WHERE id = $1")
            .bind(job)
            .fetch_one(app.state.store.pool())
            .await
            .unwrap();
        assert_eq!(title, "信号与系统");

        body["requestId"] = json!("note-edit");
        let before = note.version();
        note.add_page(Default::default()).unwrap();
        let edit = note.updates_since(&before).unwrap();
        let response = submit_during_push(&app, &token, id, &body, Some(id), edit).await;
        assert_error(response, StatusCode::CONFLICT, "VERSION_CHANGED").await;
    })
    .await;
}

#[tokio::test]
async fn purge_during_snapshot_preparation_reports_the_final_version() {
    use server::service::AppState;
    use server::service::purge::purge_workspace;
    use std::sync::Arc;

    run_test(|app| async move {
        let (user, token) = account(&app, "purge-race@example.com").await;
        let note = NoteDoc::new().unwrap();
        let id = note.id();
        let mut workspace = register_note(&app, &token, id).await;
        let version = push_note(&app, &token, &note).await;
        let before = workspace.version();
        workspace.trash_entry(id).unwrap();
        let ws_version = app
            .push_bytes(
                &token,
                "/workspace/push",
                &workspace.updates_since(&before).unwrap(),
            )
            .await;
        let body = json!({"requestId":"export-during-purge", "version":version, "format":"pdf"});
        let purge = serde_json::from_value(json!({
            "requestId":"purge", "targetId":id, "workspaceVersion":ws_version,
            "members":[{"id":id,"kind":"note","parentId":null,"version":version}]
        }))
        .unwrap();

        // The push warmed the note cache. Hold all CPU slots until the request
        // is waiting to encode its snapshot, then purge from a second instance.
        let cpu = &app.state.cpu_permits;
        let held = cpu
            .acquire_many(cpu.available_permits() as u32)
            .await
            .unwrap();
        let owners = Arc::strong_count(cpu);
        let (response, ()) = tokio::join!(submit(&app, &token, id, &body), async {
            common::wait_until(std::time::Duration::from_secs(5), || async {
                Arc::strong_count(cpu) > owners
            })
            .await;
            let other = AppState::new(
                common::default_test_config(),
                app.state.store.clone(),
                app.s3.clone(),
            );
            purge_workspace(&other, user, purge).await.unwrap();
            drop(held);
        });
        let error = assert_error(response, StatusCode::GONE, "DOC_PURGED").await;
        assert_eq!(error["finalVersion"], json!(version));
    })
    .await;
}

use server::service::exports::{
    Exporter, FrozenNote, RenderError, run_export_once, run_export_worker,
};
use server::store::ExportFormat;
use std::{sync::Arc, time::Duration};
use tokio::sync::Notify;

#[derive(Default)]
struct RenderGate {
    waiting: Notify,
    resume: Notify,
}

async fn file(app: &TestApp, token: &str, job: Uuid) -> Response {
    app.client
        .get(format!("{}/exports/{job}/file", app.base_url))
        .bearer_auth(token)
        .send()
        .await
        .unwrap()
}

struct Stub {
    hash: AssetHash,
    pause: Option<Arc<RenderGate>>,
    output: &'static [u8],
}

#[async_trait::async_trait]
impl Exporter for Stub {
    fn format(&self) -> ExportFormat {
        ExportFormat::Pdf
    }
    async fn render(&self, input: FrozenNote) -> Result<std::fs::File, RenderError> {
        assert_eq!(input.title, "采样定理");
        assert_eq!(
            input.version,
            shared_core::WireVersion::from_vv(&input.note.version()).unwrap()
        );
        assert!(input.note.assets()[&self.hash].required);
        assert_eq!(
            &input.original(self.hash).await?[..],
            common::reference_pdf_bytes()
        );
        if let Some(gate) = &self.pause {
            gate.waiting.notify_one();
            gate.resume.notified().await;
        }
        let output = self.output;
        input
            .render_blocking(move |_| {
                let mut out = tempfile::tempfile()?;
                std::io::Write::write_all(&mut out, output)?;
                Ok(out)
            })
            .await
    }
}

async fn wait_status(app: &TestApp, token: &str, job: Uuid, expected: &str) {
    common::wait_until(Duration::from_secs(8), || async {
        status(app, token, job).await.json::<Value>().await.unwrap()["status"] == expected
    })
    .await;
}

#[tokio::test]
async fn reclaimed_export_publishes_only_the_new_attempt_and_signs_the_pinned_output() {
    run_test(|app| async move {
        let PinnedPage {
            user,
            token,
            job,
            hash,
            ..
        } = hide_after_enqueue(&app).await;
        let (_, other) = account(&app, "outsider@example.com").await;
        assert_error(
            file(&app, &token, job).await,
            StatusCode::CONFLICT,
            "EXPORT_NOT_READY",
        )
        .await;
        // Hold publication at the account lock, after the real S3 write.
        let mut lock = app.state.store.pool().begin().await.unwrap();
        sqlx::query("SELECT id FROM users WHERE id=$1 FOR UPDATE")
            .bind(user)
            .execute(&mut *lock)
            .await
            .unwrap();
        let renderer = Stub {
            hash,
            pause: None,
            output: b"stale",
        };
        let state = app.state.clone();
        let old = tokio::spawn(async move { run_export_once(&state, &renderer).await.unwrap() });
        wait_status(&app, &token, job, "running").await;
        let key: String = sqlx::query_scalar("SELECT object_key FROM exports WHERE id=$1")
            .bind(job)
            .fetch_one(app.state.store.pool())
            .await
            .unwrap();
        common::wait_until(Duration::from_secs(5), || async {
            app.s3.head_object(&key).await.unwrap().is_some()
        })
        .await;
        sqlx::query("UPDATE exports SET lease_until='epoch' WHERE id=$1")
            .bind(job)
            .execute(&mut *lock)
            .await
            .unwrap();
        lock.commit().await.unwrap();
        assert!(old.await.unwrap());
        assert_error(
            file(&app, &token, job).await,
            StatusCode::CONFLICT,
            "EXPORT_NOT_READY",
        )
        .await;
        let renderer = Stub {
            hash,
            pause: None,
            output: b"published",
        };
        assert!(run_export_once(&app.state, &renderer).await.unwrap());
        wait_status(&app, &token, job, "completed").await;

        common::wait_until(Duration::from_secs(5), || async {
            app.s3.head_object(&key).await.unwrap().is_none()
        })
        .await;
        assert_error(
            file(&app, &other, job).await,
            StatusCode::NOT_FOUND,
            "NOT_FOUND",
        )
        .await;
        let until: chrono::DateTime<Utc> = sqlx::query_scalar(
            "UPDATE exports SET expires_at=clock_timestamp()+interval '30 seconds'
             WHERE id=$1 RETURNING expires_at",
        )
        .bind(job)
        .fetch_one(app.state.store.pool())
        .await
        .unwrap();
        let result = file(&app, &token, job)
            .await
            .error_for_status()
            .unwrap()
            .json::<Value>()
            .await
            .unwrap();
        assert!(result["expiresAt"].as_i64().unwrap() <= until.timestamp_millis());
        let url = result["url"].as_str().unwrap();
        assert!(!url.contains(&key));
        let data = app
            .client
            .get(url)
            .send()
            .await
            .unwrap()
            .error_for_status()
            .unwrap()
            .bytes()
            .await
            .unwrap();
        assert_eq!(&data[..], b"published");
        assert_eq!(result["hash"], json!(AssetHash::digest(&data)));
        assert_eq!(result["size"], data.len());
        assert_eq!(result["mediaType"], "application/pdf");
        assert_eq!(
            app.state
                .store
                .list_unused_assets(user, Utc::now())
                .await
                .unwrap()
                .len(),
            1
        );
    })
    .await;
}

#[tokio::test]
async fn interrupted_export_is_reclaimed_and_failed_render_releases_pins() {
    let mut config = common::default_test_config();
    config.worker_lease_secs = 1;
    common::run_test_with_config(config, |app| async move {
        let PinnedPage {
            user,
            token,
            job,
            hash,
            ..
        } = hide_after_enqueue(&app).await;
        // A sequence advances even when the first renewal transaction rolls back.
        sqlx::raw_sql(
            "CREATE SEQUENCE renewals;
            CREATE FUNCTION fail_first_renewal() RETURNS trigger LANGUAGE plpgsql AS $$
            BEGIN
                IF nextval('renewals') = 1 THEN RAISE EXCEPTION 'transient renewal failure'; END IF;
                RETURN NEW;
            END $$;
            CREATE TRIGGER fail_once BEFORE UPDATE OF lease_until ON exports
            FOR EACH ROW WHEN (OLD.status='running' AND NEW.lease_id=OLD.lease_id)
            EXECUTE FUNCTION fail_first_renewal()",
        )
        .execute(app.state.store.pool())
        .await
        .unwrap();
        let first = tokio::spawn(run_export_worker(
            app.state.clone(),
            Stub {
                hash,
                pause: Some(Arc::new(RenderGate::default())),
                output: b"interrupted",
            },
        ));
        wait_status(&app, &token, job, "running").await;
        // A second renderer cannot claim the job even after the initial lease expires.
        let contender = Stub {
            hash,
            pause: None,
            output: b"",
        };
        let initial_lease = Duration::from_secs(app.state.config.worker_lease_secs as u64);
        tokio::time::sleep(initial_lease).await;
        assert!(!run_export_once(&app.state, &contender).await.unwrap());
        first.abort();
        assert!(first.await.unwrap_err().is_cancelled());
        common::wait_until(Duration::from_secs(5), || async {
            run_export_once(&app.state, &contender).await.unwrap()
        })
        .await;
        wait_status(&app, &token, job, "failed").await;
        assert_error(
            file(&app, &token, job).await,
            StatusCode::CONFLICT,
            "EXPORT_NOT_READY",
        )
        .await;
        assert_eq!(
            app.state
                .store
                .list_unused_assets(user, Utc::now())
                .await
                .unwrap()
                .len(),
            1
        );
    })
    .await;
}

struct LargeZip;
#[async_trait::async_trait]
impl Exporter for LargeZip {
    fn format(&self) -> ExportFormat {
        ExportFormat::MarkdownZip
    }
    async fn render(&self, input: FrozenNote) -> Result<std::fs::File, RenderError> {
        input
            .render_blocking(|_| {
                let mut file = tempfile::tempfile()?;
                std::io::Write::write_all(&mut file, b"first")?;
                file.set_len(shared_core::DEFAULT_PART_SIZE + 17)?;
                Ok(file)
            })
            .await
    }
}

#[tokio::test]
async fn only_matching_workers_claim_jobs_and_multipart_preserves_bytes() {
    run_test(|app| async move {
        let PinnedPage {
            token,
            id,
            hidden_version,
            job,
            ..
        } = hide_after_enqueue(&app).await;
        assert!(!run_export_once(&app.state, &LargeZip).await.unwrap());
        let body = json!({"requestId":"zip","version":hidden_version,"format":"markdown_zip"});
        let zip = accepted(submit(&app, &token, id, &body).await).await;
        assert!(run_export_once(&app.state, &LargeZip).await.unwrap());
        wait_status(&app, &token, job, "queued").await;
        let result = file(&app, &token, zip)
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
        assert_eq!(bytes.len() as u64, shared_core::DEFAULT_PART_SIZE + 17);
        assert_eq!(&bytes[..5], b"first");
        assert!(bytes[5..].iter().all(|&b| b == 0));
        assert_eq!(result["hash"], json!(AssetHash::digest(&bytes)));
        assert_eq!(result["size"], bytes.len());
        assert_eq!(result["mediaType"], "application/zip");
    })
    .await;
}

enum Failure {
    Storage,
    Unpinned,
}
#[async_trait::async_trait]
impl Exporter for Failure {
    fn format(&self) -> ExportFormat {
        ExportFormat::Pdf
    }
    async fn render(&self, input: FrozenNote) -> Result<std::fs::File, RenderError> {
        match self {
            Self::Storage => {
                Err(server::object_store::ObjectStoreError::Transient("busy".into()).into())
            }
            Self::Unpinned => {
                input.original(AssetHash::digest(b"unrelated")).await?;
                panic!("read unpinned original")
            }
        }
    }
}

#[tokio::test]
async fn terminal_failures_release_originals_and_bound_attempts() {
    for code in ["ATTEMPTS_EXHAUSTED", "STORAGE_ERROR", "INVALID_ORIGINAL"] {
        run_test(move |app| async move {
            let PinnedPage {
                token,
                user,
                job,
                id,
                hidden_version,
                ..
            } = hide_after_enqueue(&app).await;
            let pool = app.state.store.pool();
            match code {
                "ATTEMPTS_EXHAUSTED" => {
                    let key = format!("exports/{user}/{job}/{}", Uuid::now_v7());
                    app.s3
                        .put_object(
                            &key,
                            common::reference_pdf_bytes().into(),
                            "application/pdf",
                        )
                        .await
                        .unwrap();
                    sqlx::query(
                        "UPDATE exports SET status='running', attempts=5,
                         lease_until='epoch', object_key=$2 WHERE id=$1",
                    )
                    .bind(job)
                    .bind(&key)
                    .execute(pool)
                    .await
                    .unwrap();
                    let second =
                        json!({"requestId":"next","version":hidden_version,"format":"pdf"});
                    let next = accepted(submit(&app, &token, id, &second).await).await;
                    assert!(
                        run_export_once(&app.state, &Failure::Unpinned)
                            .await
                            .unwrap()
                    );
                    wait_status(&app, &token, next, "failed").await;
                    common::wait_until(Duration::from_secs(5), || async {
                        app.s3.head_object(&key).await.unwrap().is_none()
                    })
                    .await;
                }
                "STORAGE_ERROR" => {
                    assert!(
                        run_export_once(&app.state, &Failure::Storage)
                            .await
                            .unwrap()
                    );
                    wait_status(&app, &token, job, "queued").await;
                    assert!(
                        !run_export_once(&app.state, &Failure::Storage)
                            .await
                            .unwrap()
                    );
                    assert!(
                        app.state
                            .store
                            .list_unused_assets(user, Utc::now())
                            .await
                            .unwrap()
                            .is_empty()
                    );
                    sqlx::query("UPDATE exports SET attempts=4,retry_at='epoch' WHERE id=$1")
                        .bind(job)
                        .execute(pool)
                        .await
                        .unwrap();
                    assert!(
                        run_export_once(&app.state, &Failure::Storage)
                            .await
                            .unwrap()
                    );
                }
                _ => assert!(
                    run_export_once(&app.state, &Failure::Unpinned)
                        .await
                        .unwrap()
                ),
            }
            let info = status(&app, &token, job)
                .await
                .json::<Value>()
                .await
                .unwrap();
            assert_eq!(info["status"], "failed");
            assert_eq!(info["errorCode"], code);
            assert_eq!(
                app.state
                    .store
                    .list_unused_assets(user, Utc::now())
                    .await
                    .unwrap()
                    .len(),
                1
            );
        })
        .await;
    }
}

#[tokio::test]
async fn lost_lease_cleans_late_put_and_aborts_incomplete_multipart() {
    use common::ExportWrite::*;
    for step in [Put, Create, Part, Complete] {
        let (send, receive) = tokio::sync::oneshot::channel();
        let mut config = common::default_test_config();
        config.worker_lease_secs = 1;
        common::run_test_with_object_wrapper(
            config,
            move |s3| {
                let mut gate = common::GatedObjectStore::new(s3);
                Arc::get_mut(&mut gate).unwrap().pause_export = Some(step);
                send.send(gate.clone()).ok().unwrap();
                gate
            },
            move |app| async move {
                verify_lost_upload(app, receive.await.unwrap(), step).await;
            },
        )
        .await;
    }
}

async fn verify_lost_upload(
    app: Arc<TestApp>,
    gate: Arc<common::GatedObjectStore>,
    step: common::ExportWrite,
) {
    let multipart = step != common::ExportWrite::Put;
    let PinnedPage {
        token,
        hash,
        job,
        id,
        hidden_version,
        ..
    } = hide_after_enqueue(&app).await;
    let job = if multipart {
        let body = json!({"requestId":"zip","format":"markdown_zip","version":hidden_version});
        accepted(submit(&app, &token, id, &body).await).await
    } else {
        job
    };
    let worker = tokio::spawn({
        let state = app.state.clone();
        async move {
            if multipart {
                run_export_once(&state, &LargeZip).await.unwrap()
            } else {
                run_export_once(
                    &state,
                    &Stub {
                        hash,
                        pause: None,
                        output: b"late",
                    },
                )
                .await
                .unwrap()
            }
        }
    });
    tokio::time::timeout(Duration::from_secs(5), gate.entered_export.notified())
        .await
        .unwrap();
    let store = &app.state.store;
    let key: String =
        sqlx::query_scalar("UPDATE exports SET deadline='epoch' WHERE id=$1 RETURNING object_key")
            .bind(job)
            .fetch_one(store.pool())
            .await
            .unwrap();
    store.run_periodic_maintenance(Utc::now(), 1).await.unwrap();
    common::wait_until(Duration::from_secs(6), || async {
        sqlx::query_scalar::<_, bool>(
            "SELECT EXISTS(SELECT FROM storage_deletions WHERE object_key=$1 AND status='done')",
        )
        .bind(&key)
        .fetch_one(store.pool())
        .await
        .unwrap()
    })
    .await;
    gate.release_export.notify_one();
    assert!(worker.await.unwrap());
    wait_status(&app, &token, job, "failed").await;
    if multipart {
        assert!(
            app.s3
                .list_multipart_uploads(&key)
                .await
                .unwrap()
                .is_empty()
        );
    }
    assert_eq!(
        gate.export_written
            .load(std::sync::atomic::Ordering::Acquire),
        matches!(
            step,
            common::ExportWrite::Put | common::ExportWrite::Complete
        ),
        "{step:?}"
    );
    common::wait_until(Duration::from_secs(5), || async {
        app.s3.head_object(&key).await.unwrap().is_none()
    })
    .await;
}

async fn download_export(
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

async fn markdown_package(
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

#[tokio::test]
async fn markdown_zip_preserves_rich_text_assets_and_visible_order() {
    use shared_core::markdown::{Edit, EmbedContent, ImageSource};
    use std::io::Read;
    run_test(|app| async move {
        let (_, token) = account(&app, "markdown@example.org").await;
        let mut note = NoteDoc::new().unwrap();
        let page = note.add_page(Default::default()).unwrap();
        let hidden = note.add_page(Default::default()).unwrap();
        note.delete_page(hidden).unwrap();
        let edit = |note: &mut NoteDoc, op| {
            note.edit_markdown(
                &shared_core::WireVersion::from_vv(&note.version()).unwrap(),
                op,
            )
            .unwrap()
        };
        let source = format!(
            concat!(
                "A\n# 课后总结\n10. **概率**\n  - [x] 推导\n> 引用\n",
                "[首页](#unit:{}) [删除](#unit:{}) [官网](https://example.org)\n",
                "😀==重点== $x+1$ ``a`b``\n|a|b|\n|---|---|\n|1|2|\n",
                "|$|x|$|`a|b`|\n|\\||**加粗**|\n",
                "|**甲|乙**|\n|$\\|x\\|$|`a\\|b`|\n",
                "~~~~cpp\n```\n~~~~\n\\[a^2+b^2\\]\n<script>bad</script>"
            ),
            page, hidden
        );
        edit(
            &mut note,
            Edit::Insert {
                after: Some(page),
                text: source,
            },
        );
        let id = note.replica().markdown().unwrap()[0].id;
        let png = common::fixture_png_bytes();
        let (hash, _) = app
            .upload_complete_asset(&token, shared_core::MediaType::Png, &png)
            .await;
        for _ in 0..2 {
            edit(
                &mut note,
                Edit::Embed {
                    id,
                    block: 0,
                    offset: 1,
                    content: EmbedContent::ImageBlock {
                        source: ImageSource::inspect(&png).unwrap(),
                        text: "图示".into(),
                    },
                },
            );
        }
        edit(
            &mut note,
            Edit::Embed {
                id,
                block: 0,
                offset: 1,
                content: EmbedContent::InkBlock,
            },
        );
        edit(
            &mut note,
            Edit::Draw {
                id,
                block: 1,
                samples: vec![[0.2, 0.1, 0.5], [0.3, 0.2, 0.8]],
                color: 0x80335577,
                width: 0.01,
            },
        );
        let block = note.replica().markdown().unwrap()[0].blocks[1].id.unwrap();
        edit(
            &mut note,
            Edit::Insert {
                after: Some(page),
                text: format!("[推导](#block:{block})"),
            },
        );
        let (mut archive, index, manifest, _) =
            markdown_package(&app, &token, note.replica()).await;
        assert_eq!(manifest["units"].as_array().unwrap().len(), 3);
        assert!(index.contains(&format!("[推导](#block:{block})")));
        assert!(index.contains(&format!("<a id=\"block:{block}\"></a>")));
        assert_eq!(manifest["units"][0]["unitId"], json!(page));
        assert_eq!(manifest["units"][1]["unitId"], json!(id));
        assert!(!index.contains(&format!(r#"<a id="unit:{hidden}">"#)));
        assert!(
            archive
                .by_name(&format!("assets/pages/{hidden}.svg"))
                .is_err()
        );
        assert!(index.contains(&format!("<a id=\"unit:{page}\"></a>")));
        // The uninterrupted text after the embedded objects must match source mode.
        let sections = note.replica().markdown().unwrap();
        let editor = sections
            .iter()
            .find(|s| s.id == id)
            .unwrap()
            .blocks
            .iter()
            .skip_while(|b| b.style["type"] != "heading")
            .map(|b| b.markdown_source().unwrap())
            .collect::<Vec<_>>()
            .join("\n");
        assert!(!editor.is_empty() && index.contains(&editor), "{index}");
        let blocks = manifest["units"][1]["blocks"].as_array().unwrap();
        let highlight = blocks
            .iter()
            .flat_map(|b| b["spans"].as_array().unwrap())
            .find(|s| s["attrs"]["highlight"].is_number())
            .unwrap();
        assert_eq!(
            (highlight["start"].as_u64(), highlight["end"].as_u64()),
            (Some(2), Some(4))
        );
        let path = format!("assets/images/{hash}.png");
        assert_eq!(index.matches(&path).count(), 2);
        assert_eq!(
            archive
                .file_names()
                .filter(|n| n.starts_with("assets/images/"))
                .count(),
            1
        );
        let mut data = vec![];
        archive
            .by_name(&path)
            .unwrap()
            .read_to_end(&mut data)
            .unwrap();
        assert_eq!(data, png);
        let mut ink = String::new();
        archive
            .by_name(blocks[1]["path"].as_str().unwrap())
            .unwrap()
            .read_to_string(&mut ink)
            .unwrap();
        assert!(ink.contains("#335577"));
        assert!(ink.contains(r#"width="1000" height="500" viewBox="0 0 1000 500""#));
    })
    .await;
}

#[tokio::test]
async fn markdown_zip_embeds_rotated_pdf_and_static_appearances() {
    use base64::Engine;
    use shared_core::{InkPoint, PageKind, Pen, Points, Rotation};
    use std::io::Read;
    run_test(|app| async move {
        let (_, token) = account(&app, "pages@example.org").await;
        let pdf = common::reference_pdf_bytes();
        let (hash, _) = app
            .upload_complete_asset(&token, shared_core::MediaType::Pdf, &pdf)
            .await;
        let sources = shared_core::inspect_pdf(hash, &pdf).unwrap();
        let mut note = NoteDoc::new().unwrap();
        let target = note.add_page(PageKind::Pdf(sources[0].clone())).unwrap();
        note.set_rotation(target, Rotation::Deg90).unwrap();
        note.add_stroke(
            target,
            Points::new(&[InkPoint {
                u: 0.25,
                v: 0.15,
                pressure: 0.5,
            }])
            .unwrap(),
            Pen::default(),
        )
        .unwrap();
        let forms = note.add_page(PageKind::Pdf(sources[1].clone())).unwrap();
        let copy = note.add_page(PageKind::Pdf(sources[0].clone())).unwrap();
        note.set_rotation(copy, Rotation::Deg90).unwrap();
        let unrotated = note.add_page(PageKind::Pdf(sources[0].clone())).unwrap();
        let (mut archive, index, manifest, _) =
            markdown_package(&app, &token, note.replica()).await;
        let read_svg = |archive: &mut zip::ZipArchive<std::io::Cursor<bytes::Bytes>>, id| {
            let mut svg = String::new();
            archive
                .by_name(&format!("assets/pages/{id}.svg"))
                .unwrap()
                .read_to_string(&mut svg)
                .unwrap();
            svg
        };
        let copied = read_svg(&mut archive, copy);
        assert!(!copied.contains("<path "));
        fn bitmap(svg: &str) -> &str {
            svg.split_once("base64,")
                .unwrap()
                .1
                .split('"')
                .next()
                .unwrap()
        }
        fn decode(svg: &str) -> (png::OutputInfo, Vec<u8>) {
            let data = base64::engine::general_purpose::STANDARD
                .decode(bitmap(svg))
                .unwrap();
            let mut reader = png::Decoder::new(data.as_slice()).read_info().unwrap();
            let mut pixels = vec![0; reader.output_buffer_size()];
            let info = reader.next_frame(&mut pixels).unwrap();
            (info, pixels)
        }
        let normal = decode(&read_svg(&mut archive, unrotated)).0;
        assert!(normal.width > normal.height);
        assert_eq!(manifest["missingAppearancePages"], json!([forms]));
        assert!(index.contains("查看原件"));
        for id in [target, forms] {
            let svg = read_svg(&mut archive, id);
            assert_eq!(svg.matches("<image ").count(), 1);
            let (info, pixels) = decode(&svg);
            let pixel = |x: usize, y: usize| {
                let x = x * info.width as usize / 2000;
                let y = y * info.height as usize / 1500;
                let start = 4 * (y * info.width as usize + x);
                &pixels[start..start + 3]
            };
            if id == target {
                assert!(info.width < info.height);
                assert!(pixels == decode(&copied).1);
                assert!(svg.contains("<path fill=\"#3553cd\""));
                // Map the pen centre through the actual SVG transform into the
                // background, independently of PNG resolution or compression.
                let numbers = |key: &str, end: char| {
                    svg.split_once(key)
                        .unwrap()
                        .1
                        .split(end)
                        .next()
                        .unwrap()
                        .split_whitespace()
                        .map(|s| s.parse::<f64>().unwrap())
                        .collect::<Vec<_>>()
                };
                let m = numbers("matrix(", ')');
                let bounds = numbers("viewBox=\"", '"');
                let x = (m[0] * 0.25 + m[2] * 0.15 + m[4]) / bounds[2];
                let y = (m[1] * 0.25 + m[3] * 0.15 + m[5]) / bounds[3];
                assert!((x - 0.8).abs() < 1e-5 && (y - 0.25).abs() < 1e-5);
                let c = pixel((x * 2000.).round() as usize, (y * 1500.).round() as usize);
                assert!(c[2] > 180 && c[0] < 60);
            } else {
                assert!(info.width > info.height);
                assert!(pixel(1241, 590)[2] > 180 && pixel(1241, 590)[0] < 60);
                assert!((802..870).any(|y| (1530..1610).any(|x| {
                    let c = pixel(x, y);
                    c[0] < 30 && c[1] > 80 && c[2] < 140
                })));
            }
        }
    })
    .await;
}

#[tokio::test]
async fn markdown_zip_keeps_source_and_only_annotated_chapter_sheets() {
    use lopdf::{Document, dictionary};
    use shared_core::{InkPoint, Pen, Points, WireVersion, markdown::Edit};
    use std::io::Read;
    run_test(|app| async move {
        let (_, token) = account(&app, "chapter@example.org").await;
        let mut layout = Document::with_version("1.7");
        let root = layout.new_object_id();
        let pages = (0..2)
            .map(|_| {
                let page = dictionary! {
                    "Type" => "Page",
                    "Parent" => root,
                    "MediaBox" => vec![0.into(), 0.into(), 595.into(), 842.into()]
                };
                layout.add_object(page).into()
            })
            .collect::<Vec<lopdf::Object>>();
        let tree = dictionary! {"Type" => "Pages", "Kids" => pages, "Count" => 2};
        layout.objects.insert(root, tree.into());
        let catalog = layout.add_object(dictionary! {"Type" => "Catalog", "Pages" => root});
        layout.trailer.set("Root", catalog);
        let mut bytes = vec![];
        layout.save_to(&mut bytes).unwrap();
        let (hash, _) = app
            .upload_complete_asset(&token, shared_core::MediaType::Pdf, &bytes)
            .await;
        let mut note = NoteDoc::from_markdown("# 独立页面".into()).unwrap();
        let section = note.replica().markdown().unwrap().remove(0);
        // Reflow removes the old PDF but keeps the last sheet's handwriting.
        let publish = |note: &mut NoteDoc, hash, count| {
            note.edit_markdown(
                &WireVersion::from_vv(&note.version()).unwrap(),
                Edit::Publish {
                    id: section.id,
                    source_hash: section.source_hash,
                    hash,
                    count,
                },
            )
            .unwrap();
        };
        publish(&mut note, AssetHash::digest(b"previous layout"), 3);
        let sheets = note.chapter_pages(section.id, false).unwrap();
        let id = sheets[1].unit_id;
        let overflow = sheets[2].unit_id;
        for sheet in [id, overflow] {
            note.add_stroke(
                sheet,
                Points::new(&[InkPoint {
                    u: 0.2,
                    v: 0.3,
                    pressure: 0.5,
                }])
                .unwrap(),
                Pen::default(),
            )
            .unwrap();
        }
        publish(&mut note, hash, 2);
        let (mut archive, index, manifest, _) =
            markdown_package(&app, &token, note.replica()).await;
        assert!(index.starts_with("# 独立页面"));
        assert!(index.contains(&format!("![章节手写批注 2](assets/pages/{id}.svg)")));
        let section = &manifest["units"][0];
        assert_eq!(section["standalone"], true);
        assert_eq!(section["sheets"].as_array().unwrap().len(), 2);
        assert_eq!(section["sheets"][0]["unitId"], json!(id));
        assert_eq!(section["sheets"][1]["unitId"], json!(overflow));
        assert_eq!(section["sheets"][1]["kind"], "canvasPage");
        assert!(index.contains(&format!("![章节手写批注 3](assets/pages/{overflow}.svg)")));
        assert_eq!(archive.len(), 4);
        let mut svg = String::new();
        archive
            .by_name(section["sheets"][0]["path"].as_str().unwrap())
            .unwrap()
            .read_to_string(&mut svg)
            .unwrap();
        assert!(svg.contains("<image ") && svg.contains("<path "));
        svg.clear();
        archive
            .by_name(section["sheets"][1]["path"].as_str().unwrap())
            .unwrap()
            .read_to_string(&mut svg)
            .unwrap();
        assert!(!svg.contains("<image ") && svg.contains("<path "));
    })
    .await;
}

#[tokio::test]
async fn stale_chapter_uses_frozen_text_and_retains_only_inked_overflow() {
    use hayro_syntax::object::{Array, Dict};
    use shared_core::{
        InkPoint, Points,
        markdown::{Edit, SourcePoint},
    };
    run_test(|app| async move {
        let (_, token) = account(&app, "reflow@example.org").await;
        let mut note = NoteDoc::from_markdown("old".into()).unwrap();
        let section = note.replica().markdown().unwrap().remove(0);
        let id = section.id;
        let original = common::reference_pdf_bytes();
        let hash = AssetHash::digest(&original);

        let edit = |note: &mut NoteDoc, op| {
            note.edit_markdown(
                &shared_core::WireVersion::from_vv(&note.version()).unwrap(),
                op,
            )
            .unwrap()
        };
        edit(
            &mut note,
            Edit::Publish {
                id,
                source_hash: section.source_hash,
                hash,
                count: 2,
            },
        );
        assert!(
            note.replica()
                .export_assets(shared_core::ExportFormat::MarkdownZip)
                .unwrap()
                .is_empty()
        );
        let overflow = note.chapter_pages(id, false).unwrap()[1].unit_id;
        note.add_stroke(
            overflow,
            Points::new(&[InkPoint {
                u: 0.3,
                v: 0.5,
                pressure: 0.7,
            }])
            .unwrap(),
            Default::default(),
        )
        .unwrap();
        assert_eq!(
            note.replica()
                .export_assets(shared_core::ExportFormat::MarkdownZip)
                .unwrap(),
            [hash]
        );
        assert!(
            note.replica()
                .export_assets(shared_core::ExportFormat::Pdf)
                .unwrap()
                .is_empty()
        );
        edit(
            &mut note,
            Edit::Replace {
                id,
                from: SourcePoint {
                    block: 0,
                    offset: 0,
                },
                to: SourcePoint {
                    block: 0,
                    offset: 3,
                },
                text: concat!(
                    "更新后的标题😀<br><u>下篇</u>\n===\n正文 [网站](https://example.org) ",
                    "[保留文字](https://user@example.org) [相对](file.md) ",
                    "[缺失](#unit:018f3120-2c78-7a21-befe-a30219ba0001)"
                )
                .into(),
            },
        );
        let raw = note.replica().fork_loro();
        let tree = raw.get_tree("outline");
        tree.enable_fractional_index(0);
        let node = tree.create(None).unwrap();
        let meta = tree.get_meta(node).unwrap();
        meta.insert("bookmarkId", Uuid::now_v7().to_string())
            .unwrap();
        meta.insert("title", "自定义书签").unwrap();
        meta.insert_container("hiddenBy", loro::LoroMap::new())
            .unwrap();
        meta.insert("target", loro::loro_value!({"unitId":id.to_string()}))
            .unwrap();
        let note = shared_core::NoteReplica::from_snapshot(
            &raw.export(loro::ExportMode::Snapshot).unwrap(),
        )
        .unwrap();
        // The stale publication is still referenced for sync but was never uploaded.
        assert!(note.assets()[&hash].required);
        use std::io::Read;
        let (mut archive, index, manifest, version) = markdown_package(&app, &token, &note).await;
        let outline = &manifest["outline"][0];
        assert_eq!(outline["title"], "自定义书签");
        assert_eq!(outline["parentId"], Value::Null);
        assert_eq!(outline["target"]["unitId"], json!(id));
        assert!(
            index.contains("更新后的标题")
                && index
                    .contains("[网站](https://example.org) [保留文字](https://user@example.org) [相对](file.md) 缺失"),
            "{index}"
        );
        assert!(
            manifest["units"][0]["blocks"][2]["spans"]
                .as_array()
                .unwrap()
                .iter()
                .any(|s| s["attrs"]["link"] == "https://user@example.org")
        );
        let mut svg = String::new();
        archive
            .by_name(&format!("assets/pages/{overflow}.svg"))
            .unwrap()
            .read_to_string(&mut svg)
            .unwrap();
        assert!(svg.contains("<path ") && !svg.contains("<image "));
        let bytes = download_export(
            &app,
            &token,
            note.id(),
            &version,
            &server::service::exports::PdfExport,
        )
        .await;
        let pdf = hayro_syntax::Pdf::new(bytes.to_vec()).unwrap();
        let uris: Vec<_> = pdf.pages()[0]
            .raw()
            .get::<Array>(b"Annots")
            .unwrap()
            .iter::<Dict>()
            .map(|a| {
                a.get::<Dict>(b"A")
                    .unwrap()
                    .get::<hayro_syntax::object::String>(b"URI")
                    .unwrap()
                    .as_bytes()
                    .to_vec()
            })
            .collect();
        assert_eq!(
            uris,
            [
                b"https://example.org".to_vec(),
                b"https://user@example.org".to_vec()
            ]
        );
        let pages = pdf.pages();
        assert_eq!(pages.len(), 2);
        assert!(pages[1].page_stream().unwrap().contains(&b'f'));
        let catalog = pdf.xref().get::<Dict>(pdf.xref().root_id()).unwrap();
        let outline = catalog.get::<Dict>(b"Outlines").unwrap();
        assert_eq!(outline.get::<i32>(b"Count"), Some(2));
        let heading = outline.get::<Dict>(b"Last").unwrap();
        let title = heading
            .get::<hayro_syntax::object::String>(b"Title")
            .unwrap();
        assert_eq!(
            &title.as_bytes()[2..],
            "更新后的标题😀 下篇"
                .encode_utf16()
                .flat_map(u16::to_be_bytes)
                .collect::<Vec<_>>()
        );
        assert_eq!(
            heading
                .get::<Array>(b"Dest")
                .unwrap()
                .iter::<Dict>()
                .next()
                .unwrap()
                .obj_id(),
            pages[0].raw().obj_id()
        );
    })
    .await;
}

async fn download_pdf(
    app: &TestApp,
    token: &str,
    note: &shared_core::NoteReplica,
) -> hayro_syntax::Pdf {
    register_note(app, token, note.id()).await;
    let version = push_replica(app, token, note).await;
    let bytes = download_export(
        app,
        token,
        note.id(),
        &version,
        &server::service::exports::PdfExport,
    )
    .await;
    hayro_syntax::Pdf::new(bytes.to_vec()).unwrap()
}

#[tokio::test]
async fn mixed_pdf_preserves_order_links_and_static_appearances() {
    use hayro_syntax::object::{Array, Dict};
    use shared_core::{
        InkPoint, MediaType, PageKind, Pen, Points, Rotation,
        markdown::{Edit, EmbedContent, ImageSource},
    };
    run_test(|app| async move {
        let (_, token) = account(&app, "pdf@example.org").await;
        let mut note = NoteDoc::new().unwrap();
        let bytes = common::reference_pdf_bytes();
        let hash = AssetHash::digest(&bytes);
        app.upload_complete_asset(&token, MediaType::Pdf, &bytes)
            .await;
        let pages = shared_core::inspect_pdf(hash, &bytes).unwrap();
        note.add_page(PageKind::Pdf(pages[1].clone())).unwrap();
        let target = note.add_page(PageKind::Pdf(pages[0].clone())).unwrap();
        note.set_rotation(target, Rotation::Deg90).unwrap();
        note.add_stroke(
            target,
            Points::new(&[
                InkPoint {
                    u: 0.25,
                    v: 0.15,
                    pressure: 0.5,
                },
                InkPoint {
                    u: 0.28,
                    v: 0.15,
                    pressure: 0.5,
                },
            ])
            .unwrap(),
            Pen::new(0xff0000ff, 0.01, 0.5).unwrap(),
        )
        .unwrap();
        let canvas = note.add_page(Default::default()).unwrap();
        let hidden = note.add_page(Default::default()).unwrap();
        note.delete_page(hidden).unwrap();
        note.add_page(PageKind::Pdf(pages[0].clone())).unwrap();
        let edit = |note: &mut NoteDoc, op| {
            note.edit_markdown(
                &shared_core::WireVersion::from_vv(&note.version()).unwrap(),
                op,
            )
            .unwrap()
        };
        edit(
            &mut note,
            Edit::Insert {
                after: Some(canvas),
                text: format!(
                    concat!(
                        "A\n# 课后总结\n中文😀 [首页](#unit:{}) [网站](https://example.org)\n",
                        "```cpp\nint main() {{}}\n```\n$$\\frac{{\\sqrt{{x_2}}}}{{y}}$$\n",
                        "$$\\frac{{x}}$$\n|A|B|\n|---|---|\n|1|2|"
                    ),
                    target
                ),
            },
        );
        let id = note.replica().markdown().unwrap()[0].id;
        let png = common::fixture_png_bytes();
        app.upload_complete_asset(&token, MediaType::Png, &png)
            .await;
        for content in [
            EmbedContent::ImageBlock {
                source: ImageSource::inspect(&png).unwrap(),
                text: "图示".into(),
            },
            EmbedContent::InkBlock,
        ] {
            edit(
                &mut note,
                Edit::Embed {
                    id,
                    block: 0,
                    offset: 1,
                    content,
                },
            );
        }
        edit(
            &mut note,
            Edit::Draw {
                id,
                block: 1,
                samples: vec![[0.2, 0.1, 0.5], [0.3, 0.2, 0.8]],
                color: 0x80335577,
                width: 0.01,
            },
        );
        let pdf = download_pdf(&app, &token, note.replica()).await;
        let pages = pdf.pages();
        assert_eq!(pages.len(), 6);
        assert_eq!(pages[1].base_dimensions(), (600., 800.));
        assert_eq!(pages.last().unwrap().base_dimensions(), (800., 600.));
        let links = pages[0].raw().get::<Array>(b"Annots").unwrap();
        let link = links.iter::<Dict>().next().unwrap();
        assert_eq!(
            link.get::<Array>(b"Dest")
                .unwrap()
                .iter::<Dict>()
                .next()
                .unwrap()
                .obj_id(),
            pages[1].raw().obj_id()
        );
        let chapter_links = pages[4].raw().get::<Array>(b"Annots").unwrap();
        let targets: Vec<_> = chapter_links.iter::<Dict>().collect();
        assert_eq!(targets.len(), 2);
        assert_eq!(
            targets[0]
                .get::<Array>(b"Dest")
                .unwrap()
                .iter::<Dict>()
                .next()
                .unwrap()
                .obj_id(),
            pages[1].raw().obj_id()
        );
        let external = targets[1].get::<Dict>(b"A").unwrap();
        assert_eq!(
            external
                .get::<hayro_syntax::object::String>(b"URI")
                .unwrap()
                .as_bytes(),
            b"https://example.org"
        );
        let catalog = pdf.xref().get::<Dict>(pdf.xref().root_id()).unwrap();
        assert!(!catalog.contains_key(b"AcroForm"));
        assert_eq!(
            catalog
                .get::<Dict>(b"Outlines")
                .unwrap()
                .get::<i32>(b"Count"),
            Some(2)
        );
    })
    .await;
}

/// Adjacent content streams can split a literal string and share graphics state.
#[tokio::test]
async fn pdf_combines_streams_and_resolves_named_links_without_a_layout_runtime() {
    use hayro_syntax::object::{Array, Dict, Stream};
    use pdf_writer::{Name, Ref, Str};
    let mut source = pdf_writer::Pdf::new();
    let [root, pages, page, a, b, link] = [1, 2, 3, 4, 5, 6].map(Ref::new);
    {
        let mut catalog = source.catalog(root);
        catalog.pages(pages);
        let mut tree = catalog.insert(Name(b"Names")).dict();
        let mut dests = tree.insert(Name(b"Dests")).dict();
        let mut names = dests.insert(Name(b"Names")).array();
        names.item(Str(b"top"));
        names
            .push()
            .array()
            .item(page)
            .item(Name(b"XYZ"))
            .item(pdf_writer::Null)
            .items([50, 0]);
    }
    source.pages(pages).kids([page]).count(1);
    {
        let mut p = source.page(page);
        p.parent(pages)
            .media_box(pdf_writer::Rect::new(0., 0., 200., 300.))
            .contents_array([a, b])
            .annotations([link]);
        p.resources().fonts().pair(Name(b"F"), Ref::new(7));
    }
    source.type1_font(Ref::new(7)).base_font(Name(b"Helvetica"));
    use flate2::{Compression, write::ZlibEncoder};
    use std::io::Write;
    let mut stream = ZlibEncoder::new(Vec::new(), Compression::fast());
    stream.write_all(b"q BT /F 12 Tf 10 40 Td (Nai").unwrap();
    source
        .stream(a, &stream.finish().unwrap())
        .pair(Name(b"Filter"), Name(b"FlateDecode"))
        .insert(Name(b"DecodeParms"))
        .dict()
        .pair(Name(b"Predictor"), 1);
    source.stream(b, b"Note) Tj ET Q");
    {
        let mut d = source.indirect(link).dict();
        d.pair(Name(b"Subtype"), Name(b"Link"))
            .pair(Name(b"Dest"), Str(b"top"));
        d.insert(Name(b"Rect")).array().items([-20, 10, 50, 45]);
    }
    let bytes = source.finish();
    run_test(|app| async move {
        let (_, token) = account(&app, "named@example.org").await;
        let hash = AssetHash::digest(&bytes);
        app.upload_complete_asset(&token, shared_core::MediaType::Pdf, &bytes)
            .await;
        let mut note = NoteDoc::new().unwrap();
        let src = shared_core::inspect_pdf(hash, &bytes).unwrap().remove(0);
        note.add_page(shared_core::PageKind::Pdf(src)).unwrap();
        let pdf = download_pdf(&app, &token, note.replica()).await;
        let page = pdf.pages()[0].raw();
        let resources = page.get::<Dict>(b"Resources").unwrap();
        let forms = resources.get::<Dict>(b"XObject").unwrap();
        let form = forms.get::<Stream>(forms.keys().next().unwrap()).unwrap();
        assert_eq!(
            form.decoded_data().unwrap().trim_ascii(),
            b"q BT /F 12 Tf 10 40 Td (Nai Note) Tj ET Q"
        );
        let link = page
            .get::<Array>(b"Annots")
            .unwrap()
            .iter::<Dict>()
            .next()
            .unwrap();
        assert_eq!(
            link.get::<Array>(b"Rect")
                .unwrap()
                .iter::<f64>()
                .collect::<Vec<_>>(),
            [0., 10., 50., 45.]
        );
        let dest = link.get::<Array>(b"Dest").unwrap();
        assert_eq!(dest.filter_iter::<f64>().collect::<Vec<_>>(), [0., 50.]);
    })
    .await;
}
