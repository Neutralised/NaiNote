//! Integration tests for `/workspace/*` and `/docs/{docId}/*` replica sync,
//! `eab0230` legacy snapshot wire compatibility, geometric shape control-point edits,
//! verified checkpoint compaction + incremental trusted cold recovery (`checkpoint + tail`),
//! and `413 UPDATE_TOO_LARGE` body limits (both fixed-length and chunked).

mod common;

use std::sync::Arc;
use std::time::Duration;

use bytes::Bytes;
use common::{
    default_test_config, fixture_legacy_eab0230_snapshot, run_test_with_config, wait_until,
};
use futures_util::stream;
use loro::{LoroDoc, loro_value};
use reqwest::{Body, StatusCode};
use serde_json::Value as JsonValue;
use server::http::build_router;
use server::object_store::{ObjectStore, S3ObjectStore};
use server::service::{AppState, ServerConfig};
use server::store::{PgStore, ReplicaTarget};
use shared_core::{
    ContentDigest, InkPoint, NoteDoc, NoteReplica, PageKind, Pen, Points, VersionVector,
    WireVersion, WorkspaceReplica, version_eq,
};

async fn wait_for_second_checkpoint(
    app: &common::TestApp,
    user_id: shared_core::Uuid,
    doc_id: shared_core::Uuid,
) -> shared_core::Uuid {
    let note_meta = app
        .state
        .store
        .get_replica_meta(user_id, ReplicaTarget::Note(doc_id))
        .await
        .unwrap()
        .unwrap();
    let rep_id = note_meta.replica_id;
    wait_until(Duration::from_secs(5), || {
        let pool = app.state.store.pool().clone();
        async move {
            let ckpt: Option<(i64,)> =
                sqlx::query_as("SELECT position FROM checkpoints WHERE replica_id = $1")
                    .bind(rep_id)
                    .fetch_optional(&pool)
                    .await
                    .unwrap();
            let (compacted_count,): (i64,) = sqlx::query_as(
                "SELECT COUNT(*) FROM updates WHERE replica_id = $1 AND position <= 2",
            )
            .bind(rep_id)
            .fetch_one(&pool)
            .await
            .unwrap();
            ckpt == Some((2,)) && compacted_count == 0
        }
    })
    .await;

    rep_id
}

#[tokio::test]
async fn multi_device_sync_legacy_snapshot_shape_edits_and_verified_checkpoint_cold_recovery() {
    let config = ServerConfig {
        checkpoint_interval_updates: 2,
        ..default_test_config()
    };
    run_test_with_config(config.clone(), |app| async move {
        let user_id = app
            .create_user("sync@example.com", "sync-pass", 64 * 1024 * 1024)
            .await;
        let (_, token_a, _) = app.login_native("sync@example.com", "sync-pass").await;
        let (_, token_b, _) = app.login_native("sync@example.com", "sync-pass").await;

        // Round-trip a note written by eab0230 through the server.
        let legacy_snap = fixture_legacy_eab0230_snapshot();
        let legacy_client = NoteDoc::from_snapshot(&legacy_snap).unwrap();
        let legacy_doc_id = legacy_client.id();

        let ws_snap = app
            .client
            .get(format!("{}/workspace/snapshot", app.base_url))
            .bearer_auth(&token_a)
            .send()
            .await
            .unwrap()
            .bytes()
            .await
            .unwrap();
        let mut ws_a = WorkspaceReplica::from_snapshot(&ws_snap).unwrap();
        let mut note_a = NoteDoc::new().unwrap();
        let doc_id = note_a.id();

        let ws_before = ws_a.version();
        ws_a.create_note(None, legacy_doc_id, "旧版本客户端笔记")
            .unwrap();
        ws_a.create_note(None, doc_id, "信号与系统").unwrap();
        app.push_bytes(
            &token_a,
            "/workspace/push",
            &ws_a.updates_since(&ws_before).unwrap(),
        )
        .await;

        app.push_bytes(
            &token_a,
            &format!("/docs/{legacy_doc_id}/push"),
            &legacy_snap,
        )
        .await;
        let legacy_downloaded = app
            .client
            .get(format!("{}/docs/{legacy_doc_id}/snapshot", app.base_url))
            .bearer_auth(&token_b)
            .send()
            .await
            .unwrap()
            .bytes()
            .await
            .unwrap();
        let reopened_legacy = NoteDoc::from_snapshot(&legacy_downloaded).unwrap();
        assert_eq!(reopened_legacy.view().unwrap().pages.len(), 1);
        assert_eq!(reopened_legacy.view().unwrap().pages[0].strokes.len(), 1);

        // 1. Before initial push on `doc_id`, Device B sees `initialized = false`, `pull -> 204`, `snapshot -> 409`.
        let ver_before: JsonValue = app
            .client
            .get(format!("{}/docs/{doc_id}/version", app.base_url))
            .bearer_auth(&token_b)
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        assert_eq!(ver_before["initialized"], false);

        assert!(
            app.pull_bytes(
                &token_b,
                &format!("/docs/{doc_id}/pull"),
                &WireVersion::default()
            )
            .await
            .is_none()
        );

        let uninit_snap = app
            .client
            .get(format!("{}/docs/{doc_id}/snapshot", app.base_url))
            .bearer_auth(&token_b)
            .send()
            .await
            .unwrap();
        assert_eq!(uninit_snap.status(), StatusCode::CONFLICT);
        assert_eq!(
            uninit_snap.json::<JsonValue>().await.unwrap()["code"],
            "DOC_NOT_INITIALIZED"
        );

        // 2. Push 1: Device A initializes note (`position = 1`).
        let page_id = note_a.add_page(PageKind::default()).unwrap();
        let pts_a = Points::new(&[
            InkPoint {
                u: 0.1,
                v: 0.1,
                pressure: 0.5,
            },
            InkPoint {
                u: 0.4,
                v: 0.4,
                pressure: 0.7,
            },
        ])
        .unwrap();
        note_a
            .add_stroke(page_id, pts_a.clone(), Pen::default())
            .unwrap();

        app.push_bytes(
            &token_a,
            &format!("/docs/{doc_id}/push"),
            &note_a.updates_since(&VersionVector::new()).unwrap(),
        )
        .await;

        let b_snap = app
            .client
            .get(format!("{}/docs/{doc_id}/snapshot", app.base_url))
            .bearer_auth(&token_b)
            .send()
            .await
            .unwrap()
            .bytes()
            .await
            .unwrap();
        let mut note_b = NoteDoc::from_snapshot(&b_snap).unwrap();

        // Push 2 (`position = 2`, triggers checkpoint compaction at position 2!)
        let a_before = note_a.version();
        note_a.add_stroke(page_id, pts_a, Pen::default()).unwrap();
        app.push_bytes(
            &token_a,
            &format!("/docs/{doc_id}/push"),
            &note_a.updates_since(&a_before).unwrap(),
        )
        .await;

        // Deterministically wait until checkpoint at `position = 2` is persisted and updates <= 2 are compacted!
        wait_for_second_checkpoint(&app, user_id, doc_id).await;

        // Push 3 (`position = 3`, stays as a tail update AFTER `checkpoint.position = 2` so cold
        // recovery MUST execute the incremental `recover_trusted(checkpoint @ 2, tail @ [3])` path!).
        let b_before = note_b.version();
        let pts_b = Points::new(&[
            InkPoint {
                u: 0.2,
                v: 0.8,
                pressure: 0.6,
            },
            InkPoint {
                u: 0.7,
                v: 0.3,
                pressure: 0.6,
            },
        ])
        .unwrap();
        note_b.add_stroke(page_id, pts_b, Pen::default()).unwrap();
        let wire_at_3 = app
            .push_bytes(
                &token_b,
                &format!("/docs/{doc_id}/push"),
                &note_b.updates_since(&b_before).unwrap(),
            )
            .await;

        // Spin up a brand-new cold `AppState` over the same PostgreSQL 18 DB (where positions 1..=2
        // no longer exist in `updates` — only `checkpoint @ 2` + `update @ 3` exist!) and verify
        // incremental trusted recovery + subsequent geometric shape control-point edits!
        let cold_pg = PgStore::connect_and_migrate(&app.db_url).await.unwrap();
        let cold_s3: Arc<dyn ObjectStore> = Arc::new(S3ObjectStore::new(app.s3_config.clone()));
        let cold_state = AppState::new(
            ServerConfig {
                checkpoint_interval_updates: 100,
                ..config
            },
            cold_pg,
            cold_s3,
        );
        let cold_listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let cold_addr = cold_listener.local_addr().unwrap();
        let cold_server = tokio::spawn(async move {
            let _ = axum::serve(cold_listener, build_router(cold_state)).await;
        });

        let cold_snap = app
            .client
            .get(format!("http://{cold_addr}/api/v1/docs/{doc_id}/snapshot"))
            .bearer_auth(&token_b)
            .send()
            .await
            .unwrap();
        assert_eq!(cold_snap.status(), StatusCode::OK);
        let cold_bytes = cold_snap.bytes().await.unwrap();
        let recovered_replica = NoteReplica::from_snapshot(&cold_bytes).unwrap();
        assert!(version_eq(&recovered_replica.version(), &wire_at_3.to_vv()));

        // Push geometric line shape + control-point drag onto the cold-recovered server!
        let raw = LoroDoc::new();
        raw.set_peer_id(777_001).unwrap();
        raw.import(&cold_bytes).unwrap();
        let before_shape = raw.oplog_vv();
        let shape_id = shared_core::Uuid::now_v7();
        let ink_list = raw
            .get_movable_list("units")
            .get(0)
            .unwrap()
            .into_container()
            .unwrap()
            .into_map()
            .unwrap()
            .get("ink")
            .unwrap()
            .into_container()
            .unwrap()
            .into_movable_list()
            .unwrap();
        let obj_map = ink_list.push_container(loro::LoroMap::new()).unwrap();
        obj_map.insert("objectId", shape_id.to_string()).unwrap();
        obj_map
            .insert_container("erasedSpans", loro::LoroMap::new())
            .unwrap();
        obj_map
            .insert(
                "geometry",
                loro_value!({ "kind": "line", "start": [0.1, 0.2], "end": [0.5, 0.6] }),
            )
            .unwrap();
        obj_map
            .insert(
                "brush",
                loro_value!({
                    "tip": "uniform", "blend": "normal", "streamline": 0.0,
                    "thinning": 0.0, "easing": "linear",
                    "taperStart": 0.0, "taperEnd": 0.0, "capStart": "round", "capEnd": "round",
                    "chiselAngle": 0.0, "chiselAspect": 1.0, "dashPattern": []
                }),
            )
            .unwrap();
        obj_map.insert("width", 0.003f64).unwrap();
        obj_map.insert("color", 0xFF00_0000u32).unwrap();
        obj_map.insert("fill", 0u32).unwrap();
        obj_map
            .insert(
                "transform",
                loro_value!({"scale": 1.0, "angle": 0.0, "tx": 0.0, "ty": 0.0}),
            )
            .unwrap();
        raw.commit();

        let create_payload = raw
            .export(loro::ExportMode::updates(&before_shape))
            .unwrap();
        let create_resp = app
            .client
            .post(format!("http://{cold_addr}/api/v1/docs/{doc_id}/push"))
            .bearer_auth(&token_a)
            .header("content-type", "application/octet-stream")
            .header(
                "content-digest",
                ContentDigest::of(&create_payload).to_header_value(),
            )
            .body(create_payload)
            .send()
            .await
            .unwrap();
        assert_eq!(create_resp.status(), StatusCode::OK);

        let before_drag = raw.oplog_vv();
        obj_map
            .insert(
                "geometry",
                loro_value!({ "kind": "line", "start": [0.1, 0.2], "end": [0.85, 0.9] }),
            )
            .unwrap();
        raw.commit();
        let drag_payload = raw.export(loro::ExportMode::updates(&before_drag)).unwrap();
        let drag_resp = app
            .client
            .post(format!("http://{cold_addr}/api/v1/docs/{doc_id}/push"))
            .bearer_auth(&token_a)
            .header("content-type", "application/octet-stream")
            .header(
                "content-digest",
                ContentDigest::of(&drag_payload).to_header_value(),
            )
            .body(drag_payload)
            .send()
            .await
            .unwrap();
        assert_eq!(drag_resp.status(), StatusCode::OK);

        cold_server.abort();
    })
    .await;
}

#[tokio::test]
async fn push_enforces_413_update_too_large_with_and_without_known_content_length() {
    let limit = 4096usize;
    run_test_with_config(
        ServerConfig {
            max_replica_push_bytes: limit,
            ..default_test_config()
        },
        |app| async move {
            app.create_user("limit@example.com", "pass-limit", 16 * 1024 * 1024)
                .await;
            let (_, token, _) = app.login_native("limit@example.com", "pass-limit").await;

            let oversized = vec![0xABu8; limit + 1024];
            let digest = ContentDigest::of(&oversized).to_header_value();
            let fixed_resp = app
                .client
                .post(format!("{}/workspace/push", app.base_url))
                .bearer_auth(&token)
                .header("content-type", "application/octet-stream")
                .header("content-digest", &digest)
                .body(oversized)
                .send()
                .await
                .unwrap();
            assert_eq!(fixed_resp.status(), StatusCode::PAYLOAD_TOO_LARGE);
            let fixed_json: JsonValue = fixed_resp.json().await.unwrap();
            assert_eq!(fixed_json["code"], "UPDATE_TOO_LARGE");
            assert_eq!(fixed_json["limit"], limit as u64);
            assert_eq!(fixed_json["size"], (limit + 1024) as u64);

            let chunks = vec![
                Ok::<Bytes, std::io::Error>(Bytes::from(vec![0x11; 2048])),
                Ok(Bytes::from(vec![0x22; 2048])),
                Ok(Bytes::from(vec![0x33; 2048])),
            ];
            let chunked_resp = app
                .client
                .post(format!("{}/workspace/push", app.base_url))
                .bearer_auth(&token)
                .header("content-type", "application/octet-stream")
                .header("content-digest", &digest)
                .body(Body::wrap_stream(stream::iter(chunks)))
                .send()
                .await
                .unwrap();
            assert_eq!(chunked_resp.status(), StatusCode::PAYLOAD_TOO_LARGE);
            let chunked_json: JsonValue = chunked_resp.json().await.unwrap();
            assert_eq!(chunked_json["code"], "UPDATE_TOO_LARGE");
            assert_eq!(chunked_json["limit"], limit as u64);
            assert!(
                chunked_json.get("size").is_none(),
                "chunked early-aborted body has unknown total size and must omit `size`: {chunked_json}"
            );
        },
    )
    .await;
}

#[tokio::test]
async fn mixed_note_preserves_layout_ink_and_hidden_refs_across_checkpoint_and_restore() {
    use shared_core::{MediaType, markdown::Edit};
    let config = ServerConfig {
        checkpoint_interval_updates: 2,
        ..default_test_config()
    };
    run_test_with_config(config, |app| async move {
        let user = app
            .create_user("mixed@example.com", "mixed-pass", 64 * 1024 * 1024)
            .await;
        let (_, token, _) = app.login_native("mixed@example.com", "mixed-pass").await;
        let get = async |path: &str| {
            app.client
                .get(format!("{}{path}", app.base_url))
                .bearer_auth(&token)
                .send()
                .await
                .unwrap()
                .error_for_status()
                .unwrap()
                .bytes()
                .await
                .unwrap()
        };
        let mut note = NoteDoc::from_markdown(
            "标题 | 公式\n---|---\n例题 | $n+1$\n\n~~~cpp\nint x;\n~~~\n\n🌍".into(),
        )
        .unwrap();
        let doc_id = note.id();
        let mut workspace =
            WorkspaceReplica::from_snapshot(&get("/workspace/snapshot").await).unwrap();
        let before = workspace.version();
        workspace.create_note(None, doc_id, "混合笔记").unwrap();
        app.push_bytes(
            &token,
            "/workspace/push",
            &workspace.updates_since(&before).unwrap(),
        )
        .await;

        let section = note.replica().markdown().unwrap().remove(0);
        let id = section.id;
        let page = note.add_page(PageKind::default()).unwrap();
        let edit = |note: &mut NoteDoc, op| {
            note.edit_markdown(&WireVersion::from_vv(&note.version()).unwrap(), op)
                .unwrap()
        };
        edit(
            &mut note,
            Edit::Insert {
                after: Some(page),
                text: "页后批注".into(),
            },
        );
        let pdf = common::build_many_pages_pdf(1);
        let (hash, _) = app
            .upload_complete_asset(&token, MediaType::Pdf, &pdf)
            .await;
        edit(
            &mut note,
            Edit::Publish {
                id,
                source_hash: section.source_hash,
                hash,
                count: 1,
            },
        );
        let layer = note.chapter_pages(id, false).unwrap()[0].unit_id;
        note.add_stroke(
            layer,
            Points::new(&[InkPoint {
                u: 0.2,
                v: 0.3,
                pressure: 0.5,
            }])
            .unwrap(),
            Pen::default(),
        )
        .unwrap();
        let push = format!("/docs/{doc_id}/push");
        let first = app
            .push_bytes(
                &token,
                &push,
                &note.updates_since(&VersionVector::new()).unwrap(),
            )
            .await;
        let mut peer =
            NoteDoc::from_snapshot(&get(&format!("/docs/{doc_id}/snapshot")).await).unwrap();
        edit(&mut note, Edit::Delete { id });
        let deleted = app
            .push_bytes(&token, &push, &note.updates_since(&first.to_vv()).unwrap())
            .await;
        let replica = wait_for_second_checkpoint(&app, user, doc_id).await;
        let pull = format!("/docs/{doc_id}/pull");
        peer.merge(&app.pull_bytes(&token, &pull, &first).await.unwrap())
            .unwrap();
        assert!(!peer.replica().assets()[&hash].required);
        assert_eq!(peer.deleted_cover(id).unwrap().visible_strokes().count(), 1);

        // Expire upload protection without waiting for the wall clock.
        sqlx::query("UPDATE assets SET protected_until = 'epoch' WHERE user_id = $1")
            .bind(user)
            .execute(app.state.store.pool())
            .await
            .unwrap();
        let unused = async || {
            serde_json::from_slice::<JsonValue>(&get("/assets/unused").await).unwrap()["assets"]
                .clone()
        };
        let hidden = unused().await;
        assert_eq!(hidden.as_array().unwrap().len(), 1, "{hidden}");
        assert_eq!(hidden[0]["hash"], hash.to_string());
        assert_eq!(
            hidden[0]["hiddenRefs"],
            serde_json::json!([{"docId":doc_id,"unitId":id}])
        );

        // Force the next read to rebuild from the deleted chapter plus its restore delta.
        edit(&mut note, Edit::Restore { id });
        app.push_bytes(
            &token,
            &push,
            &note.updates_since(&deleted.to_vv()).unwrap(),
        )
        .await;
        app.state.cache.remove(user, replica);
        peer.merge(&app.pull_bytes(&token, &pull, &deleted).await.unwrap())
            .unwrap();
        assert_eq!(peer.reading_order().unwrap(), note.reading_order().unwrap());
        assert_eq!(
            peer.replica().markdown().unwrap(),
            note.replica().markdown().unwrap()
        );
        assert_eq!(
            peer.chapter_pages(id, false).unwrap(),
            note.chapter_pages(id, false).unwrap()
        );
        assert!(peer.replica().assets()[&hash].required);
        assert_eq!(unused().await, serde_json::json!([]));
        let asset: JsonValue =
            serde_json::from_slice(&get(&format!("/assets/{hash}")).await).unwrap();
        let downloaded = app
            .client
            .get(asset["url"].as_str().unwrap())
            .send()
            .await
            .unwrap()
            .error_for_status()
            .unwrap()
            .bytes()
            .await
            .unwrap();
        assert_eq!(shared_core::AssetHash::digest(&downloaded), hash);
    })
    .await;
}
