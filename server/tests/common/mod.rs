//! Shared real-infrastructure integration test harness backed by isolated
//! PostgreSQL 18 databases, isolated S3 buckets with `.nainote-bucket-owner`
//! verification, real background worker loops, genuine shared media fixtures,
//! and panic-safe async teardown (`run_test` / `run_test_with_config`).

#![allow(dead_code)]

use std::fmt::Write as _;
use std::future::Future;
use std::net::SocketAddr;
use std::panic::AssertUnwindSafe;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use bytes::Bytes;
use futures_util::{FutureExt, SinkExt, StreamExt};
use reqwest::{Client, StatusCode};
use serde_json::{Value as JsonValue, json};
use server::http::build_router;
use server::object_store::{
    DEFAULT_S3_OPERATION_TIMEOUT_SECS, MultipartUploadEntry, ObjectHead, ObjectStore,
    ObjectStoreError, S3Config, S3ObjectStore, VerifiedObjectStream,
};
use server::provision_user;
use server::service::workers::spawn_background_workers;
use server::service::{AppState, ServerConfig};
use server::store::PgStore;
use shared_core::{AssetHash, ContentDigest, MediaType, Uuid, WireVersion};
use sqlx::PgPool;
use sqlx::postgres::PgPoolOptions;
use tokio::net::TcpStream;
use tokio::sync::{Mutex, Notify};
use tokio::task::JoinHandle;
use tokio_tungstenite::tungstenite::Message as WsMessage;
use tokio_tungstenite::tungstenite::client::IntoClientRequest;
use tokio_tungstenite::{MaybeTlsStream, WebSocketStream, connect_async};

pub type WsStream = WebSocketStream<MaybeTlsStream<TcpStream>>;

pub struct TestApp {
    pub state: Arc<AppState>,
    pub s3: Arc<S3ObjectStore>,
    pub client: Client,
    pub addr: SocketAddr,
    pub base_url: String,
    pub ws_url: String,
    pub admin_db_url: String,
    pub db_name: String,
    pub db_url: String,
    pub s3_config: S3Config,
    pub s3_client: aws_sdk_s3::Client,
    handles: Mutex<Vec<JoinHandle<()>>>,
    cleaned: AtomicBool,
}

pub fn default_test_config() -> ServerConfig {
    ServerConfig {
        cookie_secure: false,
        worker_poll_interval_ms: 50,
        late_write_recheck_secs: 1,
        ..ServerConfig::default()
    }
}

/// Run an async integration test against an isolated PostgreSQL 18 database and S3 bucket,
/// guaranteeing full async cleanup (deleting objects, deleting the test S3 bucket, and
/// dropping the test PostgreSQL database) even if an assertion panics mid-test.
pub async fn run_test<F, Fut>(f: F)
where
    F: FnOnce(Arc<TestApp>) -> Fut,
    Fut: Future<Output = ()>,
{
    run_test_with_config(default_test_config(), f).await;
}

pub async fn run_test_with_config<F, Fut>(config: ServerConfig, f: F)
where
    F: FnOnce(Arc<TestApp>) -> Fut,
    Fut: Future<Output = ()>,
{
    run_test_with_object_wrapper(config, |s3| s3, f).await;
}

pub async fn run_test_with_object_wrapper<W, F, Fut>(config: ServerConfig, wrap: W, f: F)
where
    W: FnOnce(Arc<S3ObjectStore>) -> Arc<dyn ObjectStore> + 'static,
    F: FnOnce(Arc<TestApp>) -> Fut,
    Fut: Future<Output = ()>,
{
    let app = TestApp::spawn_with_custom_objects(config, Box::new(wrap)).await;
    let outcome = AssertUnwindSafe(async { f(Arc::clone(&app)).await })
        .catch_unwind()
        .await;
    app.cleanup().await;
    if let Err(panic_payload) = outcome {
        std::panic::resume_unwind(panic_payload);
    }
}

type ObjectWrapper = Box<dyn FnOnce(Arc<S3ObjectStore>) -> Arc<dyn ObjectStore>>;

impl TestApp {
    async fn spawn_with_custom_objects(config: ServerConfig, wrapper: ObjectWrapper) -> Arc<Self> {
        let admin_db_url = std::env::var("TEST_DATABASE_URL").unwrap_or_else(|_| {
            "postgres://nainote:nainote_dev_password@127.0.0.1:5432/nainote".into()
        });
        let s3_endpoint =
            std::env::var("TEST_S3_ENDPOINT").unwrap_or_else(|_| "http://127.0.0.1:9000".into());
        let s3_access_key =
            std::env::var("TEST_S3_ACCESS_KEY").unwrap_or_else(|_| "nainote_s3".into());
        let s3_secret_key = std::env::var("TEST_S3_SECRET_KEY")
            .unwrap_or_else(|_| "nainote_s3_dev_password".into());

        let suffix = Uuid::now_v7().simple().to_string();
        let db_name = format!("nainote_t_{suffix}");
        let bucket_name = format!("nainote-t-{suffix}");

        let admin_pool = PgPoolOptions::new()
            .max_connections(2)
            .connect(&admin_db_url)
            .await
            .expect("connect to PostgreSQL 18 admin database (is `docker compose up -d` running?)");
        sqlx::query(&format!("CREATE DATABASE \"{db_name}\""))
            .execute(&admin_pool)
            .await
            .expect("create isolated test database");
        admin_pool.close().await;

        let db_url = replace_db_name(&admin_db_url, &db_name);
        let pg_store = PgStore::connect_and_migrate(&db_url)
            .await
            .expect("connect and migrate isolated PostgreSQL 18 test database");

        let s3_config = S3Config {
            endpoint: s3_endpoint,
            public_endpoint: None,
            region: "us-east-1".into(),
            bucket: bucket_name,
            access_key_id: s3_access_key,
            secret_access_key: s3_secret_key,
            operation_timeout: Duration::from_secs(DEFAULT_S3_OPERATION_TIMEOUT_SECS.into()),
        };
        let s3 = Arc::new(S3ObjectStore::new(s3_config.clone()));
        server::bind_storage(&pg_store, &s3, false)
            .await
            .expect("bind isolated S3 test bucket to PostgreSQL cluster_id");

        let objects = wrapper(Arc::clone(&s3));
        let state = AppState::new(config, pg_store, objects);
        let mut handles = spawn_background_workers(Arc::clone(&state));

        let router = build_router(Arc::clone(&state));
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .expect("bind ephemeral test port");
        let addr = listener.local_addr().unwrap();
        let server_task = tokio::spawn(async move {
            let _ = axum::serve(listener, router).await;
        });
        handles.push(server_task);

        let client = Client::builder()
            .redirect(reqwest::redirect::Policy::none())
            .build()
            .expect("build reqwest client");

        Arc::new(Self {
            state,
            s3,
            client,
            addr,
            base_url: format!("http://{addr}/api/v1"),
            ws_url: format!("ws://{addr}/ws/v1"),
            admin_db_url,
            db_name,
            db_url,
            s3_client: s3_config.client(),
            s3_config,
            handles: Mutex::new(handles),
            cleaned: AtomicBool::new(false),
        })
    }

    pub async fn create_user(&self, email: &str, password: &str, quota_bytes: i64) -> Uuid {
        provision_user(&self.state.store, email, password, quota_bytes)
            .await
            .expect("provision test user")
    }

    pub async fn login_native(&self, email: &str, password: &str) -> (Uuid, String, String) {
        let resp = self
            .client
            .post(format!("{}/auth/login", self.base_url))
            .json(&json!({
                "email": email,
                "password": password,
                "deviceName": "Pixel Tablet",
                "credentialDelivery": "token"
            }))
            .send()
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::OK);
        let body: JsonValue = resp.json().await.unwrap();
        let user_id: Uuid = serde_json::from_value(body["userId"].clone()).unwrap();
        let access = body["accessToken"].as_str().unwrap().to_owned();
        let refresh = body["refreshToken"].as_str().unwrap().to_owned();
        (user_id, access, refresh)
    }

    pub async fn connect_ws_native(&self, access_token: &str) -> WsStream {
        let req = self.ws_url.as_str().into_client_request().unwrap();
        let (mut ws, _) = connect_async(req).await.expect("connect WebSocket");
        let auth_frame = json!({
            "type": "AUTH",
            "accessToken": access_token,
        })
        .to_string();
        ws.send(WsMessage::Text(auth_frame.into()))
            .await
            .expect("send AUTH frame");
        let nonce = Bytes::from_static(b"ready");
        ws.send(WsMessage::Ping(nonce.clone()))
            .await
            .expect("send readiness Ping");
        let pong = tokio::time::timeout(Duration::from_secs(5), ws.next())
            .await
            .expect("WS readiness Pong timeout")
            .expect("WS stream ended before Pong")
            .expect("WS error before Pong");
        assert_eq!(pong, WsMessage::Pong(nonce));
        ws
    }

    pub async fn recv_ws_json(ws: &mut WsStream) -> JsonValue {
        loop {
            let msg = tokio::time::timeout(Duration::from_secs(5), ws.next())
                .await
                .expect("timed out waiting for WebSocket event")
                .expect("WebSocket closed unexpectedly")
                .expect("WebSocket frame error");
            if let WsMessage::Text(text) = msg {
                return serde_json::from_str(&text).expect("valid WS JSON payload");
            }
        }
    }

    pub async fn push_bytes(&self, token: &str, path: &str, payload: &[u8]) -> WireVersion {
        let digest = ContentDigest::of(payload).to_header_value();
        let resp = self
            .client
            .post(format!("{}{path}", self.base_url))
            .bearer_auth(token)
            .header("content-type", "application/octet-stream")
            .header("content-digest", digest)
            .body(payload.to_vec())
            .send()
            .await
            .unwrap();
        assert_eq!(
            resp.status(),
            StatusCode::OK,
            "push {path} failed: {}",
            resp.text().await.unwrap_or_default()
        );
        let body: JsonValue = resp.json().await.unwrap();
        serde_json::from_value(body["version"].clone()).unwrap()
    }

    pub async fn pull_bytes(&self, token: &str, path: &str, have: &WireVersion) -> Option<Vec<u8>> {
        let resp = self
            .client
            .post(format!("{}{path}", self.base_url))
            .bearer_auth(token)
            .json(&json!({ "have": have }))
            .send()
            .await
            .unwrap();
        match resp.status() {
            StatusCode::NO_CONTENT => None,
            StatusCode::OK => {
                let hdr = resp
                    .headers()
                    .get("content-digest")
                    .unwrap()
                    .to_str()
                    .unwrap()
                    .to_owned();
                let bytes = resp.bytes().await.unwrap();
                ContentDigest::verify_header(&hdr, &bytes).expect("valid pull Content-Digest");
                Some(bytes.to_vec())
            }
            other => panic!("unexpected pull status {other}"),
        }
    }

    pub async fn wait_upload_terminal(&self, token: &str, upload_id: &str) -> JsonValue {
        let deadline = Instant::now() + Duration::from_secs(15);
        loop {
            let poll_resp = self
                .client
                .get(format!("{}/uploads/{upload_id}", self.base_url))
                .bearer_auth(token)
                .send()
                .await
                .unwrap();
            assert_eq!(poll_resp.status(), StatusCode::OK);
            let body: JsonValue = poll_resp.json().await.unwrap();
            let st = body["status"].as_str().unwrap_or("");
            if !matches!(st, "uploading" | "completing" | "verifying") {
                return body;
            }
            assert!(
                Instant::now() < deadline,
                "timed out waiting for upload {upload_id} to leave {st}: {body}"
            );
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
    }

    pub async fn upload_complete_asset(
        &self,
        token: &str,
        media_type: MediaType,
        bytes: &[u8],
    ) -> (AssetHash, JsonValue) {
        let hash = AssetHash::digest(bytes);
        let create_resp = self
            .client
            .post(format!("{}/uploads", self.base_url))
            .bearer_auth(token)
            .json(&json!({
                "hash": hash,
                "size": bytes.len(),
                "mediaType": media_type,
            }))
            .send()
            .await
            .unwrap();
        assert_eq!(create_resp.status(), StatusCode::OK);
        let created: JsonValue = create_resp.json().await.unwrap();
        if created["status"] == "ready" {
            return (hash, created["asset"].clone());
        }

        let upload_id = created["uploadId"].as_str().unwrap();
        let part_size = created["partSize"].as_u64().unwrap() as usize;
        let part_count = created["partCount"].as_u64().unwrap() as u32;

        for part_num in 1..=part_count {
            let start = ((part_num - 1) as usize) * part_size;
            let end = (start + part_size).min(bytes.len());
            let slice = &bytes[start..end];
            let digest = ContentDigest::of(slice).to_header_value();

            let put_resp = self
                .client
                .put(format!(
                    "{}/uploads/{upload_id}/parts/{part_num}",
                    self.base_url
                ))
                .bearer_auth(token)
                .header("content-type", "application/octet-stream")
                .header("content-digest", digest)
                .body(slice.to_vec())
                .send()
                .await
                .unwrap();
            assert_eq!(put_resp.status(), StatusCode::NO_CONTENT);
        }

        let comp_resp = self
            .client
            .post(format!("{}/uploads/{upload_id}/complete", self.base_url))
            .bearer_auth(token)
            .send()
            .await
            .unwrap();
        assert!(
            matches!(comp_resp.status(), StatusCode::ACCEPTED | StatusCode::OK),
            "unexpected complete status: {}",
            comp_resp.status()
        );

        let body = self.wait_upload_terminal(token, upload_id).await;
        assert_eq!(
            body["status"], "ready",
            "expected upload to be ready, got {body}"
        );
        (hash, body["asset"].clone())
    }

    pub async fn cleanup(&self) {
        if self.cleaned.swap(true, Ordering::AcqRel) {
            return;
        }

        {
            let mut guard = self.handles.lock().await;
            for h in guard.drain(..) {
                h.abort();
                let _ = h.await;
            }
        }

        let cleanup = self.remove_test_bucket().await;
        let pool: PgPool = self.state.store.pool().clone();
        pool.close().await;

        let admin_pool = PgPoolOptions::new()
            .max_connections(1)
            .connect(&self.admin_db_url)
            .await
            .unwrap();
        sqlx::query(&format!(
            "DROP DATABASE IF EXISTS \"{}\" WITH (FORCE)",
            self.db_name
        ))
        .execute(&admin_pool)
        .await
        .expect("drop isolated test database");
        admin_pool.close().await;
        cleanup.expect("remove isolated test bucket");
    }

    async fn remove_test_bucket(&self) -> Result<(), Box<dyn std::error::Error>> {
        for upload in self.s3.list_multipart_uploads("").await? {
            self.s3
                .abort_multipart_upload(&upload.key, &upload.upload_id)
                .await?;
        }
        let mut pages = self
            .s3_client
            .list_objects_v2()
            .bucket(&self.s3_config.bucket)
            .into_paginator()
            .send();
        while let Some(page) = pages.next().await {
            for object in page?.contents() {
                self.s3.delete_object(object.key().unwrap()).await?;
            }
        }
        self.s3_client
            .delete_bucket()
            .bucket(&self.s3_config.bucket)
            .send()
            .await?;
        Ok(())
    }
}

impl Drop for TestApp {
    fn drop(&mut self) {
        if !self.cleaned.load(Ordering::Acquire) {
            eprintln!(
                "warning: TestApp({}) dropped without async cleanup; always wrap tests in common::run_test",
                self.db_name
            );
        }
    }
}

pub async fn wait_until<F, Fut>(timeout: Duration, mut check: F)
where
    F: FnMut() -> Fut,
    Fut: Future<Output = bool>,
{
    let deadline = Instant::now() + timeout;
    loop {
        if check().await {
            return;
        }
        assert!(
            Instant::now() < deadline,
            "condition did not become true within {timeout:?}"
        );
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
}

pub fn replace_db_name(url: &str, new_db: &str) -> String {
    match url.rfind('/') {
        Some(idx) => format!("{}/{new_db}", &url[..idx]),
        None => format!("{url}/{new_db}"),
    }
}

// ---------------- Genuine Shared Repository Media & Legacy Fixtures ----------------

fn repo_root() -> PathBuf {
    let mut p = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    p.pop();
    p
}

pub fn reference_pdf_bytes() -> Vec<u8> {
    std::fs::read(repo_root().join("docs/assets/pdf_reference.pdf"))
        .expect("read docs/assets/pdf_reference.pdf")
}

pub fn fixture_png_bytes() -> Vec<u8> {
    std::fs::read(repo_root().join("tests/fixtures/media/sample_64x48.png"))
        .expect("read tests/fixtures/media/sample_64x48.png")
}

pub fn fixture_large_webp_bytes() -> Vec<u8> {
    std::fs::read(repo_root().join("tests/fixtures/media/large_640x640.webp"))
        .expect("read tests/fixtures/media/large_640x640.webp")
}

pub fn fixture_large_icc_jpeg_bytes() -> Vec<u8> {
    std::fs::read(repo_root().join("tests/fixtures/media/large_meta_320x240.jpg"))
        .expect("read tests/fixtures/media/large_meta_320x240.jpg")
}

pub fn fixture_legacy_eab0230_snapshot() -> Vec<u8> {
    std::fs::read(repo_root().join("tests/fixtures/legacy_eab0230_note.loro"))
        .expect("read tests/fixtures/legacy_eab0230_note.loro")
}

/// Build a valid traditional-XRef PDF with `page_count` pages (e.g. 6,600 pages -> >132 KiB XRef table).
pub fn build_many_pages_pdf(page_count: usize) -> Vec<u8> {
    let mut objects = Vec::with_capacity(page_count + 2);
    objects.push("<< /Type /Catalog /Pages 2 0 R >>".to_owned());

    let mut kids = String::with_capacity(page_count * 8);
    for idx in 0..page_count {
        let obj_num = idx + 3;
        let _ = write!(kids, "{obj_num} 0 R ");
    }
    objects.push(format!(
        "<< /Type /Pages /MediaBox [0 0 612 792] /Count {page_count} /Kids [{kids}] >>"
    ));
    for _ in 0..page_count {
        objects.push("<< /Type /Page /Parent 2 0 R >>".to_owned());
    }

    let mut out = Vec::from(b"%PDF-1.7\n%\xe2\xe3\xcf\xd3\n".as_slice());
    let mut offsets = Vec::with_capacity(objects.len());
    for (i, body) in objects.iter().enumerate() {
        offsets.push(out.len());
        let obj_num = i + 1;
        out.extend_from_slice(format!("{obj_num} 0 obj\n{body}\nendobj\n").as_bytes());
    }
    let xref_offset = out.len();
    let total = objects.len() + 1;
    out.extend_from_slice(format!("xref\n0 {total}\n0000000000 65535 f \n").as_bytes());
    for off in offsets {
        out.extend_from_slice(format!("{off:010} 00000 n \n").as_bytes());
    }
    out.extend_from_slice(
        format!("trailer\n<< /Size {total} /Root 1 0 R >>\nstartxref\n{xref_offset}\n%%EOF\n")
            .as_bytes(),
    );
    out
}

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum ExportWrite {
    Put,
    Create,
    Part,
    Complete,
}

/// Gate real S3 requests so tests can advance the task lifecycle during I/O.
pub struct GatedObjectStore {
    pub pause_export: Option<ExportWrite>,
    pub export_written: AtomicBool,
    pub entered_export: Notify,
    pub release_export: Notify,
    inner: Arc<S3ObjectStore>,
    pub fail_next_verification: AtomicBool,
    pub pause_verification: AtomicBool,
    pub entered_verification: Notify,
    pub release_verification: Notify,
}

impl GatedObjectStore {
    async fn pause_write(&self, key: &str, step: ExportWrite) {
        if key.starts_with("exports/") && self.pause_export == Some(step) {
            self.entered_export.notify_one();
            self.release_export.notified().await;
        }
    }

    pub fn new(inner: Arc<S3ObjectStore>) -> Arc<Self> {
        Arc::new(Self {
            inner,
            pause_export: None,
            export_written: AtomicBool::new(false),
            entered_export: Notify::new(),
            release_export: Notify::new(),
            fail_next_verification: AtomicBool::new(false),
            pause_verification: AtomicBool::new(false),
            entered_verification: Notify::new(),
            release_verification: Notify::new(),
        })
    }
}

#[async_trait::async_trait]
impl ObjectStore for GatedObjectStore {
    async fn put_object(
        &self,
        key: &str,
        body: Bytes,
        content_type: &str,
    ) -> Result<String, ObjectStoreError> {
        self.pause_write(key, ExportWrite::Put).await;
        let result = self.inner.put_object(key, body, content_type).await?;
        if key.starts_with("exports/") {
            self.export_written.store(true, Ordering::Release);
        }
        Ok(result)
    }

    async fn create_multipart_upload(
        &self,
        key: &str,
        content_type: &str,
    ) -> Result<String, ObjectStoreError> {
        let id = self
            .inner
            .create_multipart_upload(key, content_type)
            .await?;
        self.pause_write(key, ExportWrite::Create).await;
        Ok(id)
    }

    async fn upload_part(
        &self,
        key: &str,
        upload_id: &str,
        part_number: u32,
        body: Bytes,
    ) -> Result<String, ObjectStoreError> {
        let etag = self
            .inner
            .upload_part(key, upload_id, part_number, body)
            .await?;
        if part_number == 1 {
            self.pause_write(key, ExportWrite::Part).await;
        }
        Ok(etag)
    }

    async fn complete_multipart_upload(
        &self,
        key: &str,
        upload_id: &str,
        parts: &[(u32, String)],
    ) -> Result<String, ObjectStoreError> {
        self.pause_write(key, ExportWrite::Complete).await;
        let result = self
            .inner
            .complete_multipart_upload(key, upload_id, parts)
            .await?;
        if key.starts_with("exports/") {
            self.export_written.store(true, Ordering::Release);
        }
        Ok(result)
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
