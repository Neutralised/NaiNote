//! Integration tests for attachment 24h-equivalent protection, unused listing & release,
//! automatic unreferenced GC vs hidden-ref preservation, recycle-bin permanent purge,
//! concurrent purge retries, final versions and offline child promotion.

mod common;

use std::sync::Arc;
use std::time::Duration;

use chrono::Utc;
use common::{
    default_test_config, fixture_png_bytes, reference_pdf_bytes, run_test, run_test_with_config,
    wait_until,
};
use reqwest::StatusCode;
use serde_json::{Value as JsonValue, json};
use server::service::purge::{PurgeWorkspaceRequest, purge_workspace};
use server::service::workers::run_maintenance_cycle;
use server::service::{AppState, ServerConfig};
use server::store::PgStore;
use shared_core::{
    InkPoint, MediaType, NoteDoc, PageKind, Pen, Points, PurgeMember, VersionVector, WireVersion,
    WorkspaceEntryKind, WorkspaceReplica, inspect_pdf,
};
use sqlx::postgres::PgPoolOptions;
use tokio::sync::Notify;

#[tokio::test]
async fn asset_protection_unused_release_auto_gc_and_concurrent_idempotency() {
    run_test_with_config(
        ServerConfig {
            asset_protection_secs: 2,
            ..default_test_config()
        },
        |app| async move {
            app.create_user("gc@example.com", "gc-pass", 64 * 1024 * 1024)
                .await;
            let (_, token, _) = app.login_native("gc@example.com", "gc-pass").await;

            let pdf_bytes = reference_pdf_bytes();
            let (pdf_hash, _) = app
                .upload_complete_asset(&token, MediaType::Pdf, &pdf_bytes)
                .await;
            let pages = inspect_pdf(pdf_hash, &pdf_bytes).unwrap();
            assert_eq!(pages.len(), 2);

            let unreferenced_png = fixture_png_bytes();
            let (png_hash, _) = app
                .upload_complete_asset(&token, MediaType::Png, &unreferenced_png)
                .await;

            let unused_during_protection: JsonValue = app
                .client
                .get(format!("{}/assets/unused", app.base_url))
                .bearer_auth(&token)
                .send()
                .await
                .unwrap()
                .json()
                .await
                .unwrap();
            assert_eq!(unused_during_protection["assets"], json!([]));

            run_maintenance_cycle(&app.state, Utc::now()).await;
            assert_eq!(
                app.client
                    .get(format!("{}/assets/{png_hash}", app.base_url))
                    .bearer_auth(&token)
                    .send()
                    .await
                    .unwrap()
                    .status(),
                StatusCode::OK
            );

            let ws_snap = app
                .client
                .get(format!("{}/workspace/snapshot", app.base_url))
                .bearer_auth(&token)
                .send()
                .await
                .unwrap()
                .bytes()
                .await
                .unwrap();
            let mut ws_doc = WorkspaceReplica::from_snapshot(&ws_snap).unwrap();
            let mut note = NoteDoc::new().unwrap();
            let doc_id = note.id();

            let ws_before = ws_doc.version();
            ws_doc.create_note(None, doc_id, "复习课件").unwrap();
            app.push_bytes(
                &token,
                "/workspace/push",
                &ws_doc.updates_since(&ws_before).unwrap(),
            )
            .await;

            let pdf_unit_id = note.add_page(PageKind::Pdf(pages[0].clone())).unwrap();
            note.add_page(PageKind::default()).unwrap();
            let pts = Points::new(&[
                InkPoint {
                    u: 0.2,
                    v: 0.2,
                    pressure: 0.5,
                },
                InkPoint {
                    u: 0.6,
                    v: 0.6,
                    pressure: 0.6,
                },
            ])
            .unwrap();
            let path = format!("/docs/{doc_id}/push");
            app.push_bytes(
                &token,
                &path,
                &note.updates_since(&VersionVector::new()).unwrap(),
            )
            .await;
            let before_ink = note.version();
            note.add_stroke(pdf_unit_id, pts, Pen::default()).unwrap();
            app.push_bytes(&token, &path, &note.updates_since(&before_ink).unwrap())
                .await;
            let before_delete = note.version();
            note.delete_page(pdf_unit_id).unwrap();
            app.push_bytes(&token, &path, &note.updates_since(&before_delete).unwrap())
                .await;

            // Upload protection starts on the database clock, while maintenance
            // and the unused-assets endpoint compare it with the host clock.
            let until: chrono::DateTime<Utc> =
                sqlx::query_scalar("SELECT max(protected_until) FROM assets")
                    .fetch_one(app.state.store.pool())
                    .await
                    .unwrap();
            wait_until(Duration::from_secs(10), || async { Utc::now() >= until }).await;

            run_maintenance_cycle(&app.state, Utc::now()).await;

            assert_eq!(
                app.client
                    .get(format!("{}/assets/{png_hash}", app.base_url))
                    .bearer_auth(&token)
                    .send()
                    .await
                    .unwrap()
                    .status(),
                StatusCode::NOT_FOUND
            );

            let unused_after: JsonValue = app
                .client
                .get(format!("{}/assets/unused", app.base_url))
                .bearer_auth(&token)
                .send()
                .await
                .unwrap()
                .json()
                .await
                .unwrap();
            let expected_hidden = json!([{
                "docId": doc_id,
                "unitId": pdf_unit_id,
            }]);
            assert_eq!(unused_after["assets"].as_array().unwrap().len(), 1);
            assert_eq!(unused_after["assets"][0]["hash"], pdf_hash.to_string());
            assert_eq!(unused_after["assets"][0]["hiddenRefs"], expected_hidden);

            let mismatch_release = app
                .client
                .post(format!("{}/assets/release", app.base_url))
                .bearer_auth(&token)
                .json(&json!({
                    "requestId": "rel-mismatch-1",
                    "assets": [{
                        "hash": pdf_hash,
                        "hiddenRefs": []
                    }]
                }))
                .send()
                .await
                .unwrap();
            assert_eq!(mismatch_release.status(), StatusCode::CONFLICT);
            assert_eq!(
                mismatch_release.json::<JsonValue>().await.unwrap()["code"],
                "VERSION_CHANGED"
            );

            let payload = json!({
                "requestId": "rel-concurrent-ok",
                "assets": [{
                    "hash": pdf_hash,
                    "hiddenRefs": expected_hidden,
                }]
            });
            let mut handles = Vec::new();
            for _ in 0..8 {
                let client = app.client.clone();
                let url = format!("{}/assets/release", app.base_url);
                let tok = token.clone();
                let body = payload.clone();
                handles.push(tokio::spawn(async move {
                    client
                        .post(url)
                        .bearer_auth(tok)
                        .json(&body)
                        .send()
                        .await
                        .unwrap()
                }));
            }
            for h in handles {
                let resp = h.await.unwrap();
                assert_eq!(resp.status(), StatusCode::OK);
                let body: JsonValue = resp.json().await.unwrap();
                assert_eq!(body["released"], json!([pdf_hash]));
            }

            wait_until(Duration::from_secs(5), || async {
                app.s3_client
                    .list_objects_v2()
                    .bucket(&app.s3_config.bucket)
                    .prefix("assets/")
                    .max_keys(1)
                    .send()
                    .await
                    .unwrap()
                    .contents()
                    .is_empty()
            })
            .await;

            let quota_end: JsonValue = app
                .client
                .get(format!("{}/users/me/quota", app.base_url))
                .bearer_auth(&token)
                .send()
                .await
                .unwrap()
                .json()
                .await
                .unwrap();
            assert_eq!(quota_end["usedBytes"], 0);
            assert_eq!(quota_end["reservedBytes"], 0);
        },
    )
    .await;
}

#[tokio::test]
async fn full_user_journey_purge_interleaved_idempotency_and_offline_child_promotion() {
    run_test(|app| async move {
        let user_id = app
            .create_user("journey@example.com", "journey-pass", 64 * 1024 * 1024)
            .await;
        let (_, token_online, _) = app
            .login_native("journey@example.com", "journey-pass")
            .await;
        let (_, token_offline, _) = app
            .login_native("journey@example.com", "journey-pass")
            .await;

        let ws_snap = app
            .client
            .get(format!("{}/workspace/snapshot", app.base_url))
            .bearer_auth(&token_online)
            .send()
            .await
            .unwrap()
            .bytes()
            .await
            .unwrap();
        let mut ws_online = WorkspaceReplica::from_snapshot(&ws_snap).unwrap();
        let ws_before = ws_online.version();
        let archive_folder = ws_online.create_folder(None, "Archive").unwrap();
        let mut old_note = NoteDoc::new().unwrap();
        let old_doc_id = old_note.id();
        old_note.add_page(PageKind::default()).unwrap();
        ws_online
            .create_note(Some(archive_folder), old_doc_id, "Old Homework")
            .unwrap();
        let other_folder = ws_online.create_folder(None, "Active Semester").unwrap();

        let _ws_ver_1 = app
            .push_bytes(
                &token_online,
                "/workspace/push",
                &ws_online.updates_since(&ws_before).unwrap(),
            )
            .await;
        let old_note_final_ver = app
            .push_bytes(
                &token_online,
                &format!("/docs/{old_doc_id}/push"),
                &old_note.updates_since(&VersionVector::new()).unwrap(),
            )
            .await;

        let offline_snap = app
            .client
            .get(format!("{}/workspace/snapshot", app.base_url))
            .bearer_auth(&token_offline)
            .send()
            .await
            .unwrap()
            .bytes()
            .await
            .unwrap();
        let mut ws_offline = WorkspaceReplica::from_snapshot(&offline_snap).unwrap();
        let offline_base_vv = ws_offline.version();
        let rescue_note = NoteDoc::new().unwrap();
        let rescue_doc_id = rescue_note.id();
        ws_offline
            .create_note(Some(archive_folder), rescue_doc_id, "Offline Rescue")
            .unwrap();
        let offline_ws_delta = ws_offline.updates_since(&offline_base_vv).unwrap();

        let before_trash = ws_online.version();
        ws_online.trash_entry(archive_folder).unwrap();
        let ws_ver_trashed = app
            .push_bytes(
                &token_online,
                "/workspace/push",
                &ws_online.updates_since(&before_trash).unwrap(),
            )
            .await;

        let before_rename = ws_online.version();
        ws_online.rename(other_folder, "Spring Semester").unwrap();
        app.push_bytes(
            &token_online,
            "/workspace/push",
            &ws_online.updates_since(&before_rename).unwrap(),
        )
        .await;

        let members = vec![
            PurgeMember {
                id: archive_folder,
                kind: WorkspaceEntryKind::Folder,
                parent_id: None,
                version: None,
            },
            PurgeMember {
                id: old_doc_id,
                kind: WorkspaceEntryKind::Note,
                parent_id: Some(archive_folder),
                version: Some(old_note_final_ver.clone()),
            },
        ];

        let purge_body = json!({
            "requestId": "purge-archive-1",
            "targetId": archive_folder,
            "workspaceVersion": ws_ver_trashed,
            "members": members,
        });

        // Pause one request after its first database transaction. The single
        // connection cannot be reused until the other request commits the purge.
        let checked = Arc::new(Notify::new());
        let resume = Arc::new(Notify::new());
        let gate = Arc::new(std::sync::Mutex::new(None::<(Arc<Notify>, Arc<Notify>)>));
        let on_release = Arc::clone(&gate);
        let pool = PgPoolOptions::new()
            .max_connections(1)
            .after_release(move |_, _| {
                let pause = on_release.lock().unwrap().take();
                Box::pin(async move {
                    if let Some((entered, proceed)) = pause {
                        entered.notify_one();
                        proceed.notified().await;
                    }
                    Ok(true)
                })
            })
            .connect(&app.db_url)
            .await
            .unwrap();
        let store = PgStore::migrate(pool).await.unwrap();
        let delayed = AppState::new(default_test_config(), store, app.s3.clone());
        // Drain any asynchronous pool releases from migration before arming the gate.
        wait_until(Duration::from_secs(5), || async {
            delayed.store.pool().num_idle() == 1
        })
        .await;
        *gate.lock().unwrap() = Some((checked.clone(), resume.clone()));
        let parsed: PurgeWorkspaceRequest = serde_json::from_value(purge_body.clone()).unwrap();
        let retry = tokio::spawn(async move { purge_workspace(&delayed, user_id, parsed).await });
        tokio::time::timeout(Duration::from_secs(5), checked.notified())
            .await
            .unwrap();
        let first = app
            .client
            .post(format!("{}/workspace/purge", app.base_url))
            .bearer_auth(&token_online)
            .json(&purge_body)
            .send()
            .await
            .unwrap();
        resume.notify_one();
        assert_eq!(first.status(), StatusCode::OK);
        let first_body: JsonValue = first.json().await.unwrap();
        assert_eq!(retry.await.unwrap().unwrap(), (200, first_body.clone()));

        let sequential_retry = app
            .client
            .post(format!("{}/workspace/purge", app.base_url))
            .bearer_auth(&token_online)
            .json(&purge_body)
            .send()
            .await
            .unwrap();
        assert_eq!(sequential_retry.status(), StatusCode::OK);
        assert_eq!(
            sequential_retry.json::<JsonValue>().await.unwrap(),
            first_body
        );

        let conflict_purge = app
            .client
            .post(format!("{}/workspace/purge", app.base_url))
            .bearer_auth(&token_online)
            .json(&json!({
                "requestId": "purge-archive-1",
                "targetId": archive_folder,
                "workspaceVersion": WireVersion::default(),
                "members": []
            }))
            .send()
            .await
            .unwrap();
        assert_eq!(conflict_purge.status(), StatusCode::CONFLICT);
        assert_eq!(
            conflict_purge.json::<JsonValue>().await.unwrap()["code"],
            "REQUEST_ID_CONFLICT"
        );

        for resp in [
            app.client
                .get(format!("{}/docs/{old_doc_id}/version", app.base_url))
                .bearer_auth(&token_online)
                .send()
                .await
                .unwrap(),
            app.client
                .get(format!("{}/docs/{old_doc_id}/snapshot", app.base_url))
                .bearer_auth(&token_online)
                .send()
                .await
                .unwrap(),
            app.client
                .post(format!("{}/docs/{old_doc_id}/pull", app.base_url))
                .bearer_auth(&token_online)
                .json(&json!({ "have": {} }))
                .send()
                .await
                .unwrap(),
        ] {
            assert_eq!(resp.status(), StatusCode::GONE);
            let err_json: JsonValue = resp.json().await.unwrap();
            assert_eq!(err_json["code"], "DOC_PURGED");
            assert_eq!(
                serde_json::from_value::<WireVersion>(err_json["finalVersion"].clone()).unwrap(),
                old_note_final_ver
            );
        }

        app.push_bytes(&token_offline, "/workspace/push", &offline_ws_delta)
            .await;

        let final_ws_bytes = app
            .client
            .get(format!("{}/workspace/snapshot", app.base_url))
            .bearer_auth(&token_online)
            .send()
            .await
            .unwrap()
            .bytes()
            .await
            .unwrap();
        let final_ws = WorkspaceReplica::from_snapshot(&final_ws_bytes).unwrap();
        assert!(final_ws.view().get(archive_folder).is_none());
        assert!(final_ws.view().get(old_doc_id).is_none());

        let promoted = final_ws
            .view()
            .get(rescue_doc_id)
            .expect("offline child note under purged parent must survive");
        assert_eq!(promoted.parent_id, None);
        assert!(!promoted.trashed && !promoted.in_trash);
    })
    .await;
}
