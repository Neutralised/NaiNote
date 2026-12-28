//! Integration tests for resumable S3 uploads with genuine Pillow-decodable fixtures,
//! 6,600-page large-XRef PDF, over-256-KiB WebP and ICC-metadata JPEG verification,
//! `3 x 2` part lease matrix, `.nainote-bucket-owner` cross-DB asset protection,
//! upload business expiry vs lease renewal, `verifying`-stage cancellation,
//! `recheck_until` late-write cleanup, and deterministic lease-heartbeat anti-steal proof.

mod common;

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use async_trait::async_trait;
use bytes::Bytes;
use chrono::Utc;
use common::{
    TestApp, build_many_pages_pdf, default_test_config, fixture_large_icc_jpeg_bytes,
    fixture_large_webp_bytes, fixture_png_bytes, replace_db_name, run_test, run_test_with_config,
    run_test_with_object_wrapper, wait_until,
};
use reqwest::StatusCode;
use serde_json::{Value as JsonValue, json};
use server::object_store::{
    BUCKET_OWNER_SENTINEL_KEY, MultipartUploadEntry, ObjectHead, ObjectStore, ObjectStoreError,
    S3ObjectStore, VerifiedObjectStream,
};
use server::service::ServerConfig;
use server::service::workers::run_maintenance_cycle;
use server::store::{AcquirePartLeaseParams, PartLeaseOutcome, PgStore};
use shared_core::{AssetHash, ContentDigest, MediaType, NoteDoc, PageKind, Uuid, VersionVector};
use sqlx::postgres::PgPoolOptions;
use tokio::sync::Notify;

#[tokio::test]
async fn multipart_resume_6600_page_pdf_real_webp_large_icc_jpeg_and_range_download() {
    let part_size = 5 * 1024 * 1024;
    run_test_with_config(
        ServerConfig {
            upload_part_size: part_size,
            ..default_test_config()
        },
        |app| async move {
            app.create_user("media@example.com", "media-pass", 128 * 1024 * 1024)
                .await;
            let (_, token, _) = app.login_native("media@example.com", "media-pass").await;
            let mut ws = app.connect_ws_native(&token).await;

            // 1. 6,600-page traditional-XRef PDF (>132 KiB XRef table).
            let pdf_6600 = build_many_pages_pdf(6_600);
            let pdf_hash = AssetHash::digest(&pdf_6600);
            let (_, pdf_asset) = app
                .upload_complete_asset(&token, MediaType::Pdf, &pdf_6600)
                .await;
            assert_eq!(pdf_asset["pageCount"], 6_600);

            let ready_evt = TestApp::recv_ws_json(&mut ws).await;
            assert_eq!(ready_evt["type"], "ASSET_READY");
            assert_eq!(ready_evt["hash"], pdf_hash.to_string());

            // 2. Genuine Pillow-encoded & Pillow-decodable >1.2 MiB lossless WebP (>256 KiB!).
            let real_webp = fixture_large_webp_bytes();
            assert!(real_webp.len() > 1_000_000);
            let (webp_hash, webp_asset) = app
                .upload_complete_asset(&token, MediaType::Webp, &real_webp)
                .await;
            assert_eq!(webp_asset["width"], 640);
            assert_eq!(webp_asset["height"], 640);
            assert_eq!(webp_asset["mediaType"], "image/webp");
            let _ = TestApp::recv_ws_json(&mut ws).await;

            // 3. Genuine Pillow-decodable JPEG with >330 KiB multi-chunk APP2 ICC_PROFILE before SOF0!
            let large_icc_jpg = fixture_large_icc_jpeg_bytes();
            assert!(large_icc_jpg.len() > 262_144);
            let (jpg_hash, jpg_asset) = app
                .upload_complete_asset(&token, MediaType::Jpeg, &large_icc_jpg)
                .await;
            assert_eq!(jpg_asset["width"], 320);
            assert_eq!(jpg_asset["height"], 240);
            assert_eq!(jpg_asset["mediaType"], "image/jpeg");
            let _ = TestApp::recv_ws_json(&mut ws).await;

            // An extra stream makes the PDF span two parts without shifting its xref offsets.
            let filler_len = (part_size as usize) + 400_000;
            let filler = "A".repeat(filler_len);
            let mp_pdf_objs = [
                "<< /Type /Catalog /Pages 2 0 R >>".to_owned(),
                "<< /Type /Pages /MediaBox [0 0 612 792] /Count 2 /Kids [3 0 R 4 0 R] >>"
                    .to_owned(),
                "<< /Type /Page /Parent 2 0 R >>".to_owned(),
                "<< /Type /Page /Parent 2 0 R >>".to_owned(),
                format!("<< /Length {filler_len} >>\nstream\n{filler}\nendstream"),
            ];

            let mut mp_pdf = Vec::from(b"%PDF-1.7\n%\xe2\xe3\xcf\xd3\n".as_slice());
            let mut offsets = Vec::new();
            for (idx, body) in mp_pdf_objs.iter().enumerate() {
                offsets.push(mp_pdf.len());
                mp_pdf.extend_from_slice(format!("{} 0 obj\n{body}\nendobj\n", idx + 1).as_bytes());
            }
            let xref_pos = mp_pdf.len();
            let total_objs = mp_pdf_objs.len() + 1;
            mp_pdf.extend_from_slice(
                format!("xref\n0 {total_objs}\n0000000000 65535 f \n").as_bytes(),
            );
            for off in offsets {
                mp_pdf.extend_from_slice(format!("{off:010} 00000 n \n").as_bytes());
            }
            mp_pdf.extend_from_slice(
                format!(
                    "trailer\n<< /Size {total_objs} /Root 1 0 R >>\nstartxref\n{xref_pos}\n%%EOF\n"
                )
                .as_bytes(),
            );

            let mp_hash = AssetHash::digest(&mp_pdf);
            let create_mp: JsonValue = app
                .client
                .post(format!("{}/uploads", app.base_url))
                .bearer_auth(&token)
                .json(&json!({
                    "hash": mp_hash,
                    "size": mp_pdf.len(),
                    "mediaType": "application/pdf"
                }))
                .send()
                .await
                .unwrap()
                .json()
                .await
                .unwrap();
            let mp_id = create_mp["uploadId"].as_str().unwrap();
            assert_eq!(create_mp["partCount"], 2);

            // Upload part 2 out of order, verify `409 MISSING_PARTS [1]` & session reuse, then upload part 1!
            let part2 = &mp_pdf[part_size as usize..];
            assert_eq!(
                app.client
                    .put(format!("{}/uploads/{mp_id}/parts/2", app.base_url))
                    .bearer_auth(&token)
                    .header("content-digest", ContentDigest::of(part2).to_header_value())
                    .body(part2.to_vec())
                    .send()
                    .await
                    .unwrap()
                    .status(),
                StatusCode::NO_CONTENT
            );

            let premature = app
                .client
                .post(format!("{}/uploads/{mp_id}/complete", app.base_url))
                .bearer_auth(&token)
                .send()
                .await
                .unwrap();
            assert_eq!(premature.status(), StatusCode::CONFLICT);
            let premature_json: JsonValue = premature.json().await.unwrap();
            assert_eq!(premature_json["code"], "MISSING_PARTS");
            assert_eq!(premature_json["missingParts"], json!([1]));

            let resumed: JsonValue = app
                .client
                .post(format!("{}/uploads", app.base_url))
                .bearer_auth(&token)
                .json(&json!({
                    "hash": mp_hash,
                    "size": mp_pdf.len(),
                    "mediaType": "application/pdf"
                }))
                .send()
                .await
                .unwrap()
                .json()
                .await
                .unwrap();
            assert_eq!(resumed["uploadId"], mp_id);
            assert_eq!(resumed["completedParts"], json!([2]));

            let part1 = &mp_pdf[..part_size as usize];
            assert_eq!(
                app.client
                    .put(format!("{}/uploads/{mp_id}/parts/1", app.base_url))
                    .bearer_auth(&token)
                    .header("content-digest", ContentDigest::of(part1).to_header_value())
                    .body(part1.to_vec())
                    .send()
                    .await
                    .unwrap()
                    .status(),
                StatusCode::NO_CONTENT
            );

            assert_eq!(
                app.client
                    .post(format!("{}/uploads/{mp_id}/complete", app.base_url))
                    .bearer_auth(&token)
                    .send()
                    .await
                    .unwrap()
                    .status(),
                StatusCode::ACCEPTED
            );

            let final_status = app.wait_upload_terminal(&token, mp_id).await;
            assert_eq!(final_status["status"], "ready");
            assert_eq!(final_status["asset"]["pageCount"], 2);

            // 5. Genuine PNG upload + direct presigned S3 `Range` (`206 Partial Content`) verification.
            let png_bytes = fixture_png_bytes();
            let (png_hash, png_asset) = app
                .upload_complete_asset(&token, MediaType::Png, &png_bytes)
                .await;
            assert_eq!(png_asset["width"], 64);
            assert_eq!(png_asset["height"], 48);

            let presigned: JsonValue = app
                .client
                .get(format!("{}/assets/{webp_hash}", app.base_url))
                .bearer_auth(&token)
                .send()
                .await
                .unwrap()
                .json()
                .await
                .unwrap();
            let range_resp = app
                .client
                .get(presigned["url"].as_str().unwrap())
                .header("Range", "bytes=100-499")
                .send()
                .await
                .unwrap();
            assert_eq!(range_resp.status(), StatusCode::PARTIAL_CONTENT);
            assert_eq!(
                range_resp.bytes().await.unwrap().as_ref(),
                &real_webp[100..=499]
            );

            let unknown_hash = AssetHash::digest(b"not-uploaded");
            let another_missing = AssetHash::digest(b"also-missing");
            let missing_resp: JsonValue = app
                .client
                .post(format!("{}/assets/missing", app.base_url))
                .bearer_auth(&token)
                .json(&json!({
                    "hashes": [pdf_hash, webp_hash, unknown_hash, jpg_hash, mp_hash,
                               another_missing, png_hash, unknown_hash]
                }))
                .send()
                .await
                .unwrap()
                .json()
                .await
                .unwrap();
            assert_eq!(
                missing_resp["missing"],
                json!([unknown_hash, another_missing])
            );
        },
    )
    .await;
}

#[tokio::test]
async fn part_lease_3x2_matrix_and_quota_enforcement() {
    let png = fixture_png_bytes();
    let quota_limit = (png.len() as i64) + 128;
    run_test_with_config(
        ServerConfig {
            part_lease_secs: 1,
            ..default_test_config()
        },
        move |app| {
            let png = png.clone();
            async move {
                let user_id = app
                    .create_user("lease@example.com", "lease-pass", quota_limit)
                    .await;
                let (_, token, _) = app.login_native("lease@example.com", "lease-pass").await;

                let huge_webp = fixture_large_webp_bytes();
                let quota_resp = app
                    .client
                    .post(format!("{}/uploads", app.base_url))
                    .bearer_auth(&token)
                    .json(&json!({
                        "hash": AssetHash::digest(&huge_webp),
                        "size": huge_webp.len(),
                        "mediaType": "image/webp"
                    }))
                    .send()
                    .await
                    .unwrap();
                assert_eq!(quota_resp.status(), StatusCode::PAYLOAD_TOO_LARGE);
                assert_eq!(
                    quota_resp.json::<JsonValue>().await.unwrap()["code"],
                    "QUOTA_EXCEEDED"
                );

                // Note sync succeeds unimpeded when attachment upload is blocked by quota.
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
                let mut ws_doc = shared_core::WorkspaceReplica::from_snapshot(&ws_snap).unwrap();
                let mut note = NoteDoc::new().unwrap();
                note.add_page(PageKind::default()).unwrap();
                let ws_before = ws_doc.version();
                ws_doc.create_note(None, note.id(), "Offline Note").unwrap();
                app.push_bytes(
                    &token,
                    "/workspace/push",
                    &ws_doc.updates_since(&ws_before).unwrap(),
                )
                .await;
                app.push_bytes(
                    &token,
                    &format!("/docs/{}/push", note.id()),
                    &note.updates_since(&VersionVector::new()).unwrap(),
                )
                .await;

                let hash = AssetHash::digest(&png);
                let created: JsonValue = app
                    .client
                    .post(format!("{}/uploads", app.base_url))
                    .bearer_auth(&token)
                    .json(&json!({
                        "hash": hash,
                        "size": png.len(),
                        "mediaType": "image/png"
                    }))
                    .send()
                    .await
                    .unwrap()
                    .json()
                    .await
                    .unwrap();
                let upload_id: Uuid = serde_json::from_value(created["uploadId"].clone()).unwrap();

                let bad_digest_resp = app
                    .client
                    .put(format!("{}/uploads/{upload_id}/parts/1", app.base_url))
                    .bearer_auth(&token)
                    .header(
                        "content-digest",
                        ContentDigest::of(b"wrong").to_header_value(),
                    )
                    .body(png.clone())
                    .send()
                    .await
                    .unwrap();
                assert_eq!(bad_digest_resp.status(), StatusCode::BAD_REQUEST);

                let mut corrupted = png.clone();
                corrupted[0] ^= 0xFF;
                let corrupt_sha = AssetHash::digest(&corrupted);
                let attempt_key_1 = format!("assets/{user_id}/{}", Uuid::now_v7());
                let lease_res = app
                    .state
                    .store
                    .acquire_part_lease(AcquirePartLeaseParams {
                        user_id,
                        upload_id,
                        part_number: 1,
                        expected_len: png.len() as u64,
                        measured_sha256: corrupt_sha,
                        lease_id: Uuid::now_v7(),
                        lease_secs: 2,
                        single_part_attempt_key: Some(&attempt_key_1),
                        recheck_window_secs: 1,
                    })
                    .await
                    .unwrap();
                assert!(matches!(lease_res, PartLeaseOutcome::Acquired { .. }));

                let in_prog = app
                    .client
                    .put(format!("{}/uploads/{upload_id}/parts/1", app.base_url))
                    .bearer_auth(&token)
                    .header(
                        "content-digest",
                        ContentDigest::of(&corrupted).to_header_value(),
                    )
                    .body(corrupted.clone())
                    .send()
                    .await
                    .unwrap();
                assert_eq!(in_prog.status(), StatusCode::CONFLICT);
                assert_eq!(
                    in_prog.json::<JsonValue>().await.unwrap()["code"],
                    "PART_IN_PROGRESS"
                );

                let conflict_active = app
                    .client
                    .put(format!("{}/uploads/{upload_id}/parts/1", app.base_url))
                    .bearer_auth(&token)
                    .header("content-digest", ContentDigest::of(&png).to_header_value())
                    .body(png.clone())
                    .send()
                    .await
                    .unwrap();
                assert_eq!(conflict_active.status(), StatusCode::CONFLICT);
                assert_eq!(
                    conflict_active.json::<JsonValue>().await.unwrap()["code"],
                    "PART_CONFLICT"
                );

                tokio::time::sleep(Duration::from_millis(2200)).await;

                let takeover = app
                    .client
                    .put(format!("{}/uploads/{upload_id}/parts/1", app.base_url))
                    .bearer_auth(&token)
                    .header("content-digest", ContentDigest::of(&png).to_header_value())
                    .body(png.clone())
                    .send()
                    .await
                    .unwrap();
                assert_eq!(takeover.status(), StatusCode::NO_CONTENT);

                let same_confirmed = app
                    .client
                    .put(format!("{}/uploads/{upload_id}/parts/1", app.base_url))
                    .bearer_auth(&token)
                    .header("content-digest", ContentDigest::of(&png).to_header_value())
                    .body(png.clone())
                    .send()
                    .await
                    .unwrap();
                assert_eq!(same_confirmed.status(), StatusCode::NO_CONTENT);

                let diff_confirmed = app
                    .client
                    .put(format!("{}/uploads/{upload_id}/parts/1", app.base_url))
                    .bearer_auth(&token)
                    .header(
                        "content-digest",
                        ContentDigest::of(&corrupted).to_header_value(),
                    )
                    .body(corrupted)
                    .send()
                    .await
                    .unwrap();
                assert_eq!(diff_confirmed.status(), StatusCode::CONFLICT);
                assert_eq!(
                    diff_confirmed.json::<JsonValue>().await.unwrap()["code"],
                    "PART_CONFLICT"
                );
            }
        },
    )
    .await;
}

#[tokio::test]
async fn publish_waiting_on_a_row_lock_cannot_outlive_the_upload() {
    run_test(|app| async move {
        let user = app
            .create_user("deadline@example.com", "test-pass", 5_000_000)
            .await;
        let store = &app.state.store;
        let png = fixture_png_bytes();
        let hash = AssetHash::digest(&png);
        let result = server::service::uploads::create_upload(
            &app.state,
            user,
            server::service::uploads::CreateUploadRequest {
                hash,
                size: png.len() as u64,
                media_type: MediaType::Png,
            },
        )
        .await
        .unwrap();
        let id = result.upload_id.unwrap();
        let lease = Uuid::now_v7();
        sqlx::query(
            "UPDATE uploads SET status='verifying', lease_id=$2,
                     lease_until=clock_timestamp() + interval '1 minute',
                     expires_at=clock_timestamp() + interval '2 seconds' WHERE id=$1",
        )
        .bind(id)
        .bind(lease)
        .execute(store.pool())
        .await
        .unwrap();

        // Hold the lock without changing the tuple, so PostgreSQL does not have to
        // re-evaluate the SELECT list after the waiting publisher wakes up.
        let mut guard = store.pool().begin().await.unwrap();
        let pid: i32 =
            sqlx::query_scalar("SELECT pg_backend_pid() FROM uploads WHERE id=$1 FOR UPDATE")
                .bind(id)
                .fetch_one(&mut *guard)
                .await
                .unwrap();
        let wait_for_expiry = async {
            wait_until(Duration::from_secs(5), || async {
                sqlx::query_scalar::<_, bool>(
                    "SELECT EXISTS(SELECT 1 FROM pg_stat_activity
                    WHERE datname=current_database() AND $1=ANY(pg_blocking_pids(pid)))",
                )
                .bind(pid)
                .fetch_one(store.pool())
                .await
                .unwrap()
            })
            .await;
            let expired = || async {
                sqlx::query_scalar::<_, bool>(
                    "SELECT clock_timestamp() >= expires_at FROM uploads WHERE id=$1",
                )
                .bind(id)
                .fetch_one(store.pool())
                .await
                .unwrap()
            };
            assert!(
                !expired().await,
                "publisher must start waiting before expiry"
            );
            wait_until(Duration::from_secs(5), expired).await;
            guard.commit().await.unwrap();
        };
        let meta = shared_core::inspect_asset(MediaType::Png, hash, &png).unwrap();
        let (published, ()) = tokio::join!(
            store.publish_verified_upload(user, id, lease, &meta, 3600, 1),
            wait_for_expiry
        );
        assert!(!published.unwrap());
        run_maintenance_cycle(&app.state, Utc::now()).await;
        assert!(store.get_asset(user, hash).await.unwrap().is_none());
        let quota = store.get_quota(user).await.unwrap();
        assert_eq!((quota.used_bytes, quota.reserved_bytes), (0, 0));
    })
    .await;
}

#[tokio::test]
async fn serve_finishes_an_interrupted_first_binding_without_replacing_the_marker() {
    run_test(|app| async move {
        // Recreate a crash between the conditional S3 put and the database commit.
        let bucket_id: Uuid =
            sqlx::query_scalar("UPDATE storage_meta SET bucket_id = NULL RETURNING OLD.bucket_id")
                .fetch_one(app.state.store.pool())
                .await
                .unwrap();
        let restarted = PgStore::connect_and_migrate(&app.db_url).await.unwrap();
        server::bind_storage(&restarted, &app.s3, false)
            .await
            .unwrap();
        let recovered: Uuid = sqlx::query_scalar("SELECT bucket_id FROM storage_meta")
            .fetch_one(restarted.pool())
            .await
            .unwrap();
        assert_eq!(recovered, bucket_id);
        server::bind_storage(&restarted, &app.s3, false)
            .await
            .unwrap();
        restarted.pool().close().await;
    })
    .await;
}

#[tokio::test]
async fn concurrent_first_starts_agree_on_the_bucket_and_reject_a_different_bucket_id() {
    run_test(|app| async move {
        let db = &app.state.store;
        sqlx::query("UPDATE storage_meta SET bucket_id = NULL")
            .execute(db.pool())
            .await
            .unwrap();
        app.s3
            .delete_object(BUCKET_OWNER_SENTINEL_KEY)
            .await
            .unwrap();
        let (first, second) = tokio::join!(
            server::bind_storage(db, &app.s3, false),
            server::bind_storage(db, &app.s3, false),
        );
        first.unwrap();
        second.unwrap();
        server::bind_storage(db, &app.s3, false).await.unwrap();

        sqlx::query("UPDATE storage_meta SET bucket_id = $1")
            .bind(Uuid::now_v7())
            .execute(db.pool())
            .await
            .unwrap();
        for explicit in [false, true] {
            assert!(matches!(
                server::bind_storage(db, &app.s3, explicit).await,
                Err(ObjectStoreError::BucketMismatch)
            ));
        }
    })
    .await;
}

#[tokio::test]
async fn bind_bucket_without_assets_neither_creates_nor_claims_another_bucket() {
    run_test(|app| async move {
        let db = &app.state.store;
        let mut config = app.s3_config.clone();
        config.bucket = format!("nainote-t-{}", Uuid::now_v7().simple());
        let bucket = config.bucket.clone();
        let other = S3ObjectStore::new(config);
        assert!(matches!(
            server::bind_storage(db, &other, true).await,
            Err(ObjectStoreError::BucketMismatch)
        ));
        let missing = app
            .s3_client
            .head_bucket()
            .bucket(&bucket)
            .send()
            .await
            .unwrap_err();
        assert_eq!(missing.raw_response().unwrap().status().as_u16(), 404);

        app.s3_client
            .create_bucket()
            .bucket(&bucket)
            .send()
            .await
            .unwrap();
        let empty = server::bind_storage(db, &other, true).await;
        // DeleteBucket succeeds only if no sentinel was written.
        app.s3_client
            .delete_bucket()
            .bucket(&bucket)
            .send()
            .await
            .unwrap();
        assert!(matches!(empty, Err(ObjectStoreError::BucketMismatch)));
        server::bind_storage(db, &app.s3, false).await.unwrap();
    })
    .await;
}

#[tokio::test]
async fn unbound_database_without_assets_cannot_claim_an_unmarked_populated_bucket() {
    run_test(|app| async move {
        let db = &app.state.store;
        sqlx::query("UPDATE storage_meta SET bucket_id = NULL")
            .execute(db.pool())
            .await
            .unwrap();
        app.s3
            .delete_object(BUCKET_OWNER_SENTINEL_KEY)
            .await
            .unwrap();
        assert!(matches!(
            server::bind_storage(db, &app.s3, true).await,
            Err(ObjectStoreError::BucketMismatch)
        ));
        app.s3
            .put_object(
                "unrelated",
                Bytes::from_static(b"data"),
                "application/octet-stream",
            )
            .await
            .unwrap();
        assert!(matches!(
            server::bind_storage(db, &app.s3, false).await,
            Err(ObjectStoreError::UnboundNonEmptyBucket)
        ));
        assert!(matches!(
            server::bind_storage(db, &app.s3, true).await,
            Err(ObjectStoreError::BucketMismatch)
        ));
        assert!(
            app.s3
                .head_object(BUCKET_OWNER_SENTINEL_KEY)
                .await
                .unwrap()
                .is_none()
        );
        let bucket_id: Option<Uuid> = sqlx::query_scalar("SELECT bucket_id FROM storage_meta")
            .fetch_one(db.pool())
            .await
            .unwrap();
        assert_eq!(bucket_id, None);
    })
    .await;
}

#[tokio::test]
async fn bound_database_refuses_a_new_bucket_even_after_restart() {
    run_test(|app| async move {
        app.create_user("binding@example.com", "owner-pass", 5_000_000)
            .await;
        let (_, token, _) = app.login_native("binding@example.com", "owner-pass").await;
        app.upload_complete_asset(&token, MediaType::Png, &fixture_png_bytes())
            .await;
        let db = PgStore::connect_and_migrate(&app.db_url).await.unwrap();
        server::bind_storage(&db, &app.s3, false).await.unwrap();
        let mut config = app.s3_config.clone();
        config.bucket = format!("nainote-t-{}", Uuid::now_v7().simple());
        let bucket = config.bucket.clone();
        app.s3_client
            .create_bucket()
            .bucket(&bucket)
            .send()
            .await
            .unwrap();
        let other = S3ObjectStore::new(config);
        let automatic = server::bind_storage(&db, &other, false).await;
        let explicit = server::bind_storage(&db, &other, true).await;
        // DeleteBucket succeeds only if neither attempt left an owner marker.
        app.s3_client
            .delete_bucket()
            .bucket(&bucket)
            .send()
            .await
            .unwrap();
        db.pool().close().await;
        assert!(matches!(automatic, Err(ObjectStoreError::BucketMismatch)));
        assert!(matches!(explicit, Err(ObjectStoreError::BucketMismatch)));
    })
    .await;
}

#[tokio::test]
async fn bucket_owner_sentinel_prevents_switched_empty_database_from_deleting_durable_assets() {
    run_test(|app| async move {
        app.create_user("owner@example.com", "owner-pass", 64 * 1024 * 1024)
            .await;
        let (_, token, _) = app.login_native("owner@example.com", "owner-pass").await;

        // Database A registers a durable asset.
        let png = fixture_png_bytes();
        let (png_hash, _) = app
            .upload_complete_asset(&token, MediaType::Png, &png)
            .await;

        // An unrelated database cannot take over this bucket, even with explicit binding.
        let db_b_name = format!("nainote_t_foreign_{}", Uuid::now_v7().simple());
        let admin_pool = PgPoolOptions::new()
            .max_connections(1)
            .connect(&app.admin_db_url)
            .await
            .unwrap();
        sqlx::query(&format!("CREATE DATABASE \"{db_b_name}\""))
            .execute(&admin_pool)
            .await
            .unwrap();

        let db_b_url = replace_db_name(&app.admin_db_url, &db_b_name);
        let store_b = PgStore::connect_and_migrate(&db_b_url).await.unwrap();
        assert_ne!(store_b.cluster_id(), app.state.store.cluster_id());

        let bind_err = server::bind_storage(&store_b, &app.s3, true)
            .await
            .expect_err("foreign PostgreSQL cluster must be rejected by bucket owner sentinel");
        assert!(
            matches!(bind_err, ObjectStoreError::BucketOwnerMismatch { .. }),
            "unexpected sentinel error: {bind_err:?}"
        );

        // Even if someone constructed a state on `store_b` and advanced maintenance 20 minutes
        // into the future, `assets/` is NEVER blindly scanned-and-deleted!
        let state_b = server::service::AppState::new(
            ServerConfig {
                orphan_grace_secs: 0,
                ..default_test_config()
            },
            store_b.clone(),
            app.s3.clone(),
        );
        run_maintenance_cycle(&state_b, Utc::now() + chrono::Duration::minutes(20)).await;

        // Cleanup `db_b` before further assertions.
        store_b.pool().close().await;
        drop(state_b);
        drop(store_b);
        sqlx::query(&format!(
            "DROP DATABASE IF EXISTS \"{db_b_name}\" WITH (FORCE)"
        ))
        .execute(&admin_pool)
        .await
        .unwrap();
        admin_pool.close().await;

        // 3. Back on Database A: the durable asset still exists in S3 and downloads `200 OK`!
        let presigned: JsonValue = app
            .client
            .get(format!("{}/assets/{png_hash}", app.base_url))
            .bearer_auth(&token)
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        let dl = app
            .client
            .get(presigned["url"].as_str().unwrap())
            .send()
            .await
            .unwrap();
        assert_eq!(dl.status(), StatusCode::OK);
        assert_eq!(dl.bytes().await.unwrap().as_ref(), png.as_slice());

        // A missing marker requires an explicit check of the registered keys.
        app.s3
            .delete_object(BUCKET_OWNER_SENTINEL_KEY)
            .await
            .unwrap();
        let legacy_err = server::bind_storage(&app.state.store, &app.s3, false)
            .await
            .expect_err("non-empty bucket without sentinel must require explicit bind");
        assert!(matches!(legacy_err, ObjectStoreError::BucketMismatch));

        server::bind_storage(&app.state.store, &app.s3, true)
            .await
            .expect("explicit bind-bucket should recover a missing marker after checking assets");
    })
    .await;
}

/// Pause verification or inject a single transient read error against a real S3 bucket.
struct GatedObjectStore {
    inner: Arc<S3ObjectStore>,
    fail_next_verification: AtomicBool,
    pause_verification: AtomicBool,
    entered_verification: Notify,
    release_verification: Notify,
}

impl GatedObjectStore {
    fn new(inner: Arc<S3ObjectStore>) -> Arc<Self> {
        Arc::new(Self {
            inner,
            fail_next_verification: AtomicBool::new(false),
            pause_verification: AtomicBool::new(false),
            entered_verification: Notify::new(),
            release_verification: Notify::new(),
        })
    }
}

#[async_trait]
impl ObjectStore for GatedObjectStore {
    async fn put_object(
        &self,
        key: &str,
        body: Bytes,
        content_type: &str,
    ) -> Result<String, ObjectStoreError> {
        self.inner.put_object(key, body, content_type).await
    }

    async fn create_multipart_upload(
        &self,
        key: &str,
        content_type: &str,
    ) -> Result<String, ObjectStoreError> {
        self.inner.create_multipart_upload(key, content_type).await
    }

    async fn upload_part(
        &self,
        key: &str,
        upload_id: &str,
        part_number: u32,
        body: Bytes,
    ) -> Result<String, ObjectStoreError> {
        self.inner
            .upload_part(key, upload_id, part_number, body)
            .await
    }

    async fn complete_multipart_upload(
        &self,
        key: &str,
        upload_id: &str,
        parts: &[(u32, String)],
    ) -> Result<String, ObjectStoreError> {
        self.inner
            .complete_multipart_upload(key, upload_id, parts)
            .await
    }

    async fn abort_multipart_upload(
        &self,
        key: &str,
        upload_id: &str,
    ) -> Result<(), ObjectStoreError> {
        self.inner.abort_multipart_upload(key, upload_id).await
    }

    async fn head_object(&self, key: &str) -> Result<Option<ObjectHead>, ObjectStoreError> {
        self.inner.head_object(key).await
    }

    async fn stream_for_verification(
        &self,
        key: &str,
    ) -> Result<VerifiedObjectStream, ObjectStoreError> {
        if self.fail_next_verification.swap(false, Ordering::AcqRel) {
            return Err(ObjectStoreError::Transient("interrupted GetObject".into()));
        }
        let res = self.inner.stream_for_verification(key).await;
        if self.pause_verification.load(Ordering::Acquire) {
            self.entered_verification.notify_waiters();
            self.release_verification.notified().await;
        }
        res
    }

    async fn delete_object(&self, key: &str) -> Result<(), ObjectStoreError> {
        self.inner.delete_object(key).await
    }

    async fn presign_get(
        &self,
        key: &str,
        start: std::time::SystemTime,
        ttl_secs: u64,
    ) -> Result<String, ObjectStoreError> {
        self.inner.presign_get(key, start, ttl_secs).await
    }

    async fn list_multipart_uploads(
        &self,
        prefix: &str,
    ) -> Result<Vec<MultipartUploadEntry>, ObjectStoreError> {
        self.inner.list_multipart_uploads(prefix).await
    }
}

#[tokio::test]
async fn verification_can_retry_after_the_last_multipart_completion_attempt() {
    use server::service::uploads::{CreateUploadRequest, create_upload};

    run_test_with_object_wrapper(
        default_test_config(),
        |s3| {
            let gate = GatedObjectStore::new(s3);
            gate.fail_next_verification.store(true, Ordering::Release);
            gate
        },
        |app| async move {
            let user = app
                .create_user("retry@example.com", "retry-pass", 32 * 1024 * 1024)
                .await;
            let (_, token, _) = app.login_native("retry@example.com", "retry-pass").await;
            let mut jpg = fixture_large_icc_jpeg_bytes();
            jpg.resize(app.state.config.upload_part_size as usize + 1, 0);
            let hash = AssetHash::digest(&jpg);
            let size = jpg.len() as u64;
            let upload = create_upload(
                &app.state,
                user,
                CreateUploadRequest {
                    hash,
                    size,
                    media_type: MediaType::Jpeg,
                },
            )
            .await
            .unwrap();
            assert_eq!(upload.part_count, Some(2));
            let id = upload.upload_id.unwrap();
            let pool = app.state.store.pool();
            // Recover after S3 assembled the object but the completion response was lost.
            // The next claim is the fifth attempt. Only the first GetObject will fail.
            let key: String =
                sqlx::query_scalar("SELECT staging_object_key FROM uploads WHERE id = $1")
                    .bind(id)
                    .fetch_one(pool)
                    .await
                    .unwrap();
            app.s3
                .put_object(&key, jpg.into(), "image/jpeg")
                .await
                .unwrap();
            sqlx::query(
                "UPDATE uploads SET status = 'completing', attempt_count = 4 WHERE id = $1",
            )
            .bind(id)
            .execute(pool)
            .await
            .unwrap();

            let result = app.wait_upload_terminal(&token, &id.to_string()).await;
            assert_eq!(result["status"], "ready", "{result}");
            assert_eq!(result["asset"]["hash"], hash.to_hex());
            let quota = app.state.store.get_quota(user).await.unwrap();
            assert_eq!((quota.used_bytes, quota.reserved_bytes), (size as i64, 0));
        },
    )
    .await;
}

#[tokio::test]
async fn heartbeat_prevents_steal_verifying_cancel_works_expired_uploads_stop_and_late_writes_recheck()
 {
    let gate_holder: Arc<std::sync::Mutex<Option<Arc<GatedObjectStore>>>> =
        Arc::new(std::sync::Mutex::new(None));
    let gate_slot = Arc::clone(&gate_holder);

    run_test_with_object_wrapper(
        ServerConfig {
            worker_lease_secs: 1,
            late_write_recheck_secs: 2,
            orphan_grace_secs: 0,
            ..default_test_config()
        },
        move |s3| {
            let gated = GatedObjectStore::new(s3);
            *gate_slot.lock().unwrap() = Some(Arc::clone(&gated));
            gated
        },
        move |app| {
            let gate = gate_holder.lock().unwrap().clone().unwrap();
            async move {
                let user_id = app
                    .create_user("state@example.com", "state-pass", 64 * 1024 * 1024)
                    .await;
                let (_, token, _) = app.login_native("state@example.com", "state-pass").await;

                // Hold verification past the first lease and check the competing worker.
                // Pause `stream_for_verification` for 1.7s (> `worker_lease_secs = 1`!).
                // At 1.7s, a competing worker attempting `claim_upload_task` MUST get `None`
                // because `LeaseHeartbeatGuard` actively renewed `lease_until`!
                gate.pause_verification.store(true, Ordering::Release);
                let entered_notified = gate.entered_verification.notified();

                let png = fixture_png_bytes();
                let png_hash = AssetHash::digest(&png);
                let created_a: JsonValue = app
                    .client
                    .post(format!("{}/uploads", app.base_url))
                    .bearer_auth(&token)
                    .json(&json!({
                        "hash": png_hash,
                        "size": png.len(),
                        "mediaType": "image/png"
                    }))
                    .send()
                    .await
                    .unwrap()
                    .json()
                    .await
                    .unwrap();
                let up_a = created_a["uploadId"].as_str().unwrap();
                app.client
                    .put(format!("{}/uploads/{up_a}/parts/1", app.base_url))
                    .bearer_auth(&token)
                    .header("content-digest", ContentDigest::of(&png).to_header_value())
                    .body(png.clone())
                    .send()
                    .await
                    .unwrap();
                app.client
                    .post(format!("{}/uploads/{up_a}/complete", app.base_url))
                    .bearer_auth(&token)
                    .send()
                    .await
                    .unwrap();

                tokio::time::timeout(Duration::from_secs(5), entered_notified)
                    .await
                    .expect("worker entered stream_for_verification");

                // Sleep 1.65s — past the initial 1.0s lease! Without heartbeat renewal, `claim_upload_task`
                // would steal the task right here!
                tokio::time::sleep(Duration::from_millis(1650)).await;
                let steal_attempt = app
                    .state
                    .store
                    .claim_upload_task(Uuid::now_v7(), 1)
                    .await
                    .unwrap();
                assert!(
                    steal_attempt.is_none(),
                    "active heartbeat must prevent competing worker from stealing in-flight verification!"
                );

                gate.pause_verification.store(false, Ordering::Release);
                gate.release_verification.notify_waiters();

                let done_a = app.wait_upload_terminal(&token, up_a).await;
                assert_eq!(done_a["status"], "ready");

                // Cancel during verification and simulate a late S3 write.
                gate.pause_verification.store(true, Ordering::Release);
                let entered_b = gate.entered_verification.notified();

                let jpg = fixture_large_icc_jpeg_bytes();
                let jpg_hash = AssetHash::digest(&jpg);
                let created_b: JsonValue = app
                    .client
                    .post(format!("{}/uploads", app.base_url))
                    .bearer_auth(&token)
                    .json(&json!({
                        "hash": jpg_hash,
                        "size": jpg.len(),
                        "mediaType": "image/jpeg"
                    }))
                    .send()
                    .await
                    .unwrap()
                    .json()
                    .await
                    .unwrap();
                let up_b = created_b["uploadId"].as_str().unwrap();
                let up_b_uuid: Uuid = serde_json::from_value(created_b["uploadId"].clone()).unwrap();

                app.client
                    .put(format!("{}/uploads/{up_b}/parts/1", app.base_url))
                    .bearer_auth(&token)
                    .header("content-digest", ContentDigest::of(&jpg).to_header_value())
                    .body(jpg.clone())
                    .send()
                    .await
                    .unwrap();
                let comp_b = app
                    .client
                    .post(format!("{}/uploads/{up_b}/complete", app.base_url))
                    .bearer_auth(&token)
                    .send()
                    .await
                    .unwrap();
                assert_eq!(comp_b.status(), StatusCode::ACCEPTED);

                tokio::time::timeout(Duration::from_secs(5), entered_b)
                    .await
                    .expect("worker entered verifying for upload B");

                // Read staging key before cancelling so we can simulate a late S3 write landing after initial delete!
                let (staging_key_b,): (String,) =
                    sqlx::query_as("SELECT staging_object_key FROM uploads WHERE id = $1")
                        .bind(up_b_uuid)
                        .fetch_one(app.state.store.pool())
                        .await
                        .unwrap();

                // Cancel while upload B is actively in `verifying`!
                let cancel_verifying = app
                    .client
                    .delete(format!("{}/uploads/{up_b}", app.base_url))
                    .bearer_auth(&token)
                    .send()
                    .await
                    .unwrap();
                assert_eq!(
                    cancel_verifying.status(),
                    StatusCode::NO_CONTENT,
                    "cancelling an active `verifying` upload must succeed with 204!"
                );

                // Release the paused verifier: lease fencing MUST prevent it from publishing `ready`!
                gate.pause_verification.store(false, Ordering::Release);
                gate.release_verification.notify_waiters();

                wait_until(Duration::from_secs(5), || {
                    let s3 = Arc::clone(&app.s3);
                    let key = staging_key_b.clone();
                    async move { s3.head_object(&key).await.unwrap().is_none() }
                })
                .await;

                // Simulate a late in-flight `PutObject` arriving in S3 *after* the first deletion ran,
                // while `recheck_until` (`2s` window) is still active!
                app.s3
                    .put_object(
                        &staging_key_b,
                        Bytes::from_static(b"late-arriving-put"),
                        "image/jpeg",
                    )
                    .await
                    .unwrap();
                assert!(app.s3.head_object(&staging_key_b).await.unwrap().is_some());

                // The retained `storage_deletions` recheck pass automatically re-deletes `staging_key_b`!
                wait_until(Duration::from_secs(5), || {
                    let s3 = Arc::clone(&app.s3);
                    let key = staging_key_b.clone();
                    async move { s3.head_object(&key).await.unwrap().is_none() }
                })
                .await;

                let status_b: JsonValue = app
                    .client
                    .get(format!("{}/uploads/{up_b}", app.base_url))
                    .bearer_auth(&token)
                    .send()
                    .await
                    .unwrap()
                    .json()
                    .await
                    .unwrap();
                assert_eq!(status_b["status"], "cancelled");
                assert_eq!(
                    app.client
                        .get(format!("{}/assets/{jpg_hash}", app.base_url))
                        .bearer_auth(&token)
                        .send()
                        .await
                        .unwrap()
                        .status(),
                    StatusCode::NOT_FOUND
                );

                // --- Part C: Business Deadline (`expires_at`) Stops Claim, Stops Renew, and Settles in Maintenance ---
                let expired_up_id = Uuid::now_v7();
                let expired_lease_id = Uuid::now_v7();
                let expired_key = format!("assets/{user_id}/expired-{}", Uuid::now_v7());
                sqlx::query("UPDATE users SET reserved_bytes = reserved_bytes + 1024 WHERE id = $1")
                    .bind(user_id)
                    .execute(app.state.store.pool())
                    .await
                    .unwrap();
                sqlx::query(
                    "INSERT INTO uploads \
                     (id, user_id, expected_hash, total_size, media_type, part_size, part_count, \
                      status, staging_object_key, lease_id, lease_until, expires_at) \
                     VALUES ($1, $2, $3, 1024, 'image/png', 8388608, 1, 'verifying', $4, \
                             $5, clock_timestamp() + interval '60 seconds', \
                             clock_timestamp() - interval '1 second')",
                )
                .bind(expired_up_id)
                .bind(user_id)
                .bind(AssetHash::digest(b"expired-test").as_bytes().as_slice())
                .bind(&expired_key)
                .bind(expired_lease_id)
                .execute(app.state.store.pool())
                .await
                .unwrap();

                // Renewing an upload whose `expires_at` has passed MUST return `false`!
                assert!(
                    !app.state
                        .store
                        .renew_upload_lease(expired_up_id, expired_lease_id, 60)
                        .await
                        .unwrap(),
                    "expired upload must not be able to renew lease"
                );
                // Clearing lease and trying to claim an upload whose `expires_at` has passed MUST return `None`!
                sqlx::query("UPDATE uploads SET lease_id = NULL, lease_until = NULL WHERE id = $1")
                    .bind(expired_up_id)
                    .execute(app.state.store.pool())
                    .await
                    .unwrap();
                assert!(
                    app.state
                        .store
                        .claim_upload_task(Uuid::now_v7(), 60)
                        .await
                        .unwrap()
                        .is_none(),
                    "expired upload must never be claimed by workers"
                );

                // Restore an active task lease on the expired row and run maintenance: maintenance MUST
                // still transition it to `expired` and release the 1024 reserved bytes!
                sqlx::query(
                    "UPDATE uploads SET lease_id = $2, lease_until = clock_timestamp() + interval '60 seconds' WHERE id = $1",
                )
                .bind(expired_up_id)
                .bind(expired_lease_id)
                .execute(app.state.store.pool())
                .await
                .unwrap();

                run_maintenance_cycle(&app.state, Utc::now()).await;

                let expired_view = app
                    .state
                    .store
                    .get_upload_session(user_id, expired_up_id)
                    .await
                    .unwrap()
                    .unwrap();
                assert_eq!(expired_view.status, "expired");

                let quota_after: JsonValue = app
                    .client
                    .get(format!("{}/users/me/quota", app.base_url))
                    .bearer_auth(&token)
                    .send()
                    .await
                    .unwrap()
                    .json()
                    .await
                    .unwrap();
                assert_eq!(quota_after["reservedBytes"], 0);

                // Also verify low-frequency `ListMultipartUploads` orphan sweep still aborts untracked MPUs!
                let orphan_mpu_key = format!("assets/{user_id}/orphan-mpu-{}", Uuid::now_v7());
                app.s3
                    .create_multipart_upload(&orphan_mpu_key, "application/pdf")
                    .await
                    .unwrap();
                assert_eq!(
                    app.s3.list_multipart_uploads("assets/").await.unwrap().len(),
                    1
                );
                run_maintenance_cycle(&app.state, Utc::now() + chrono::Duration::seconds(2)).await;
                assert!(
                    app.s3
                        .list_multipart_uploads("assets/")
                        .await
                        .unwrap()
                        .is_empty()
                );
            }
        },
    )
    .await;
}
