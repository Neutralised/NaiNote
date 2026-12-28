//! Axum HTTP router and request handlers for `/api/v1` and `/ws/v1`.

use std::sync::Arc;

use axum::body::{Body, to_bytes};
use axum::extract::rejection::JsonRejection;
use axum::extract::{DefaultBodyLimit, Path, State};
use axum::http::header::{CONTENT_LENGTH, CONTENT_TYPE, SET_COOKIE};
use axum::http::{HeaderMap, HeaderValue, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::{delete, get, post, put};
use axum::{Json, Router};
use bytes::{Bytes, BytesMut};
use chrono::{Duration, Utc};
use futures_util::StreamExt;
use serde::{Deserialize, Serialize};
use serde_json::json;
use shared_core::{AssetHash, ContentDigest, MAX_PDF_BYTES, Uuid};

use crate::auth::{
    build_session_clear_cookie, build_session_set_cookie, extract_bearer_token,
    extract_session_cookie, generate_opaque_token, has_session_cookie, hash_token,
    verify_cookie_mode_origin, verify_password, verify_token_mode_headers,
};
use crate::error::{ApiError, ApiResult};
use crate::service::AppState;
use crate::service::exports::{CreateExportRequest, create_export};
use crate::service::purge::{PurgeWorkspaceRequest, purge_workspace};
use crate::service::replicas::{
    PullRequest, get_note_version, get_workspace_version, pull_replica, push_replica,
    snapshot_replica,
};
use crate::service::uploads::{
    CreateUploadRequest, MissingAssetsRequest, ReleaseAssetsRequest, cancel_upload,
    complete_upload, create_upload, find_missing, get_upload, list_unused, preflight_upload_part,
    presign_asset, release_assets, upload_part,
};
use crate::store::{AuthenticatedToken, CreateSessionParams, CredentialDelivery, ReplicaTarget};
use crate::ws::ws_handler;

const CONTENT_DIGEST_HEADER: &str = "content-digest";

pub fn build_router(state: Arc<AppState>) -> Router {
    let body_ceiling = (MAX_PDF_BYTES as usize).max(state.config.max_replica_push_bytes);
    let sessions = Router::new()
        .route("/auth/register", post(register_handler))
        .route("/auth/login", post(login_handler))
        .route("/auth/refresh", post(refresh_handler))
        .route("/auth/logout", post(logout_handler))
        .layer(DefaultBodyLimit::max(16 * 1024));
    let api = Router::new()
        .route("/users/me/quota", get(quota_handler))
        // Workspace replica
        .route("/workspace/version", get(workspace_version_handler))
        .route("/workspace/pull", post(workspace_pull_handler))
        .route("/workspace/snapshot", get(workspace_snapshot_handler))
        .route("/workspace/push", post(workspace_push_handler))
        .route("/workspace/purge", post(workspace_purge_handler))
        // Note replicas
        .route("/docs/{doc_id}/version", get(note_version_handler))
        .route("/docs/{doc_id}/pull", post(note_pull_handler))
        .route("/docs/{doc_id}/snapshot", get(note_snapshot_handler))
        .route("/docs/{doc_id}/push", post(note_push_handler))
        // Cloud exports
        .route("/docs/{doc_id}/exports", post(create_export_handler))
        .route("/exports/{job_id}", get(export_status_handler))
        .route("/exports/{job_id}/file", get(export_file_handler))
        // Assets & Uploads
        .route("/assets/missing", post(missing_assets_handler))
        .route("/assets/unused", get(unused_assets_handler))
        .route("/assets/release", post(release_assets_handler))
        .route("/assets/{hash}", get(get_asset_handler))
        .route("/uploads", post(create_upload_handler))
        .route("/uploads/{id}", get(get_upload_handler))
        .route("/uploads/{id}", delete(cancel_upload_handler))
        .route(
            "/uploads/{id}/parts/{part_number}",
            put(upload_part_handler),
        )
        .route("/uploads/{id}/complete", post(complete_upload_handler))
        .layer(DefaultBodyLimit::max(body_ceiling));

    Router::new()
        .nest("/api/v1", api.merge(sessions))
        .route("/ws/v1", get(ws_handler))
        .with_state(state)
}

async fn require_auth(state: &AppState, headers: &HeaderMap) -> ApiResult<AuthenticatedToken> {
    let token = extract_bearer_token(headers)?;
    let digest = hash_token(&token);
    state
        .store
        .authenticate_token(&digest, Utc::now())
        .await?
        .ok_or(ApiError::Unauthorized("invalid or expired access token"))
}

fn parse_uuid_v7_param(raw: &str) -> ApiResult<Uuid> {
    Ok(shared_core::parse_id(raw)?)
}

fn require_content_digest(headers: &HeaderMap) -> ApiResult<&str> {
    headers
        .get(CONTENT_DIGEST_HEADER)
        .and_then(|v| v.to_str().ok())
        .ok_or_else(|| ApiError::InvalidData("missing Content-Digest header".into()))
}

fn binary_response(bytes: Bytes) -> Response {
    let digest = ContentDigest::of(&bytes).to_header_value();
    let mut resp = (StatusCode::OK, bytes).into_response();
    resp.headers_mut().insert(
        CONTENT_TYPE,
        HeaderValue::from_static("application/octet-stream"),
    );
    if let Ok(hv) = HeaderValue::from_str(&digest) {
        resp.headers_mut().insert(CONTENT_DIGEST_HEADER, hv);
    }
    resp
}

/// Stream a `POST R/push` body up to `limit` bytes (`docs/protocol.md` §同步中的原子性).
///
/// If the request exceeds `limit`, aborts reading immediately and returns
/// `413 UPDATE_TOO_LARGE` with `limit` (always present) and `size` (included only
/// when the complete request byte length is accurately known, e.g. via `Content-Length`).
async fn read_replica_push_body(headers: &HeaderMap, body: Body, limit: usize) -> ApiResult<Bytes> {
    let limit_u64 = limit as u64;
    let declared_len = match headers.get(CONTENT_LENGTH) {
        Some(raw) => {
            let text = raw
                .to_str()
                .map_err(|_| ApiError::InvalidData("malformed Content-Length header".into()))?;
            let parsed = text
                .trim()
                .parse::<u64>()
                .map_err(|_| ApiError::InvalidData("malformed Content-Length header".into()))?;
            Some(parsed)
        }
        None => None,
    };

    if let Some(len) = declared_len
        && len > limit_u64
    {
        return Err(ApiError::UpdateTooLarge {
            size: Some(len),
            limit: limit_u64,
        });
    }

    let initial_cap = declared_len
        .and_then(|n| usize::try_from(n).ok())
        .unwrap_or(16 * 1024)
        .min(limit)
        .min(1024 * 1024);
    let mut buf = BytesMut::with_capacity(initial_cap);
    let mut stream = body.into_data_stream();

    while let Some(frame_res) = stream.next().await {
        let chunk = frame_res
            .map_err(|_| ApiError::InvalidData("unreadable replica update request body".into()))?;
        if buf.len().saturating_add(chunk.len()) > limit {
            return Err(ApiError::UpdateTooLarge {
                size: declared_len.filter(|&n| n > limit_u64),
                limit: limit_u64,
            });
        }
        buf.extend_from_slice(&chunk);
    }

    if let Some(len) = declared_len
        && buf.len() as u64 != len
    {
        return Err(ApiError::InvalidData(
            "request body length did not match Content-Length".into(),
        ));
    }

    Ok(buf.freeze())
}

// ---------------- Auth & Quota Handlers ----------------

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct LoginRequest {
    email: String,
    password: String,
    device_name: String,
    credential_delivery: Option<String>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct AuthTokenResponse {
    user_id: Uuid,
    access_token: String,
    expires_at: i64,
    #[serde(skip_serializing_if = "Option::is_none")]
    refresh_token: Option<String>,
}

#[derive(Default, Deserialize)]
#[serde(rename_all = "camelCase")]
struct RefreshOrLogoutBody {
    expected_user_id: Option<Uuid>,
    refresh_token: Option<String>,
}

fn login_fields(
    state: &AppState,
    headers: &HeaderMap,
    req: &LoginRequest,
) -> ApiResult<CredentialDelivery> {
    let delivery_raw = req
        .credential_delivery
        .as_deref()
        .ok_or_else(|| ApiError::InvalidData("missing credentialDelivery".into()))?;
    let delivery = CredentialDelivery::parse(delivery_raw)
        .ok_or_else(|| ApiError::InvalidData("unknown credentialDelivery".into()))?;

    match delivery {
        CredentialDelivery::Cookie => verify_cookie_mode_origin(headers, &state.config.web_origin)?,
        CredentialDelivery::Token => verify_token_mode_headers(headers)?,
    }

    if req.email.trim().is_empty() || req.password.is_empty() || req.device_name.trim().is_empty() {
        return Err(ApiError::InvalidData(
            "email, password, and deviceName are required".into(),
        ));
    }
    Ok(delivery)
}

async fn register_handler(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    body: Result<Json<LoginRequest>, JsonRejection>,
) -> ApiResult<Response> {
    let req = match body {
        Ok(Json(req)) => req,
        Err(JsonRejection::JsonSyntaxError(_) | JsonRejection::JsonDataError(_)) => {
            return Err(ApiError::InvalidData("invalid registration request".into()));
        }
        Err(rejection) => return Ok(rejection.into_response()),
    };
    let delivery = login_fields(&state, &headers, &req)?;
    let email = req.email.trim();
    if email.len() > 254
        || email.contains(|c: char| c.is_whitespace() || c.is_control())
        || !email.split_once('@').is_some_and(|(name, host)| {
            !name.is_empty()
                && !host.contains('@')
                && host.contains('.')
                && host.split('.').all(|part| !part.is_empty())
        })
    {
        return Err(ApiError::InvalidData("invalid email".into()));
    }
    if !(8..=128).contains(&req.password.chars().count()) || req.password.trim().is_empty() {
        return Err(ApiError::InvalidData(
            "password must contain 8 to 128 characters and cannot be blank".into(),
        ));
    }
    let user_id = crate::provision_user(
        &state.store,
        email,
        &req.password,
        crate::DEFAULT_QUOTA_BYTES,
    )
    .await?;
    let mut response = start_session(&state, user_id, req.device_name.trim(), delivery).await?;
    *response.status_mut() = StatusCode::CREATED;
    Ok(response)
}

async fn login_handler(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Json(req): Json<LoginRequest>,
) -> ApiResult<Response> {
    let delivery = login_fields(&state, &headers, &req)?;
    let Some(user) = state.store.find_user_by_email(req.email.trim()).await? else {
        return Err(ApiError::Unauthorized("invalid email or password"));
    };
    if !verify_password(req.password, user.password_hash).await? {
        return Err(ApiError::Unauthorized("invalid email or password"));
    }
    start_session(&state, user.user_id, req.device_name.trim(), delivery).await
}

async fn start_session(
    state: &AppState,
    user_id: Uuid,
    device: &str,
    delivery: CredentialDelivery,
) -> ApiResult<Response> {
    let now = Utc::now();
    let session_expires = now + Duration::seconds(state.config.session_ttl_secs);
    let access_expires = now + Duration::seconds(state.config.access_token_ttl_secs);
    let (session_secret, session_hash) = generate_opaque_token();
    let (access_token, access_hash) = generate_opaque_token();

    state
        .store
        .create_session(CreateSessionParams {
            user_id,
            device_name: device,
            delivery,
            credential_hash: &session_hash,
            session_expires_at: session_expires,
            access_token_hash: &access_hash,
            access_expires_at: access_expires,
        })
        .await?;

    let mut response = Json(AuthTokenResponse {
        user_id,
        access_token,
        expires_at: access_expires.timestamp_millis(),
        refresh_token: (delivery == CredentialDelivery::Token).then(|| session_secret.clone()),
    })
    .into_response();
    if delivery == CredentialDelivery::Cookie {
        let cookie = build_session_set_cookie(
            &session_secret,
            state.config.session_ttl_secs,
            state.config.cookie_secure,
        );
        response.headers_mut().insert(
            SET_COOKIE,
            HeaderValue::from_str(&cookie)
                .map_err(|_| ApiError::Internal("invalid Set-Cookie header".into()))?,
        );
    }
    Ok(response)
}

fn parse_optional_refresh_body(bytes: &[u8]) -> ApiResult<RefreshOrLogoutBody> {
    if bytes.iter().all(|b| b.is_ascii_whitespace()) {
        return Ok(RefreshOrLogoutBody::default());
    }
    serde_json::from_slice(bytes)
        .map_err(|_| ApiError::InvalidData("malformed JSON request body".into()))
}

fn resolve_long_lived_credential(
    state: &AppState,
    headers: &HeaderMap,
    body: &RefreshOrLogoutBody,
) -> ApiResult<(CredentialDelivery, [u8; 32])> {
    let cookie_cred = extract_session_cookie(headers);
    let body_cred = body
        .refresh_token
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty());

    match (cookie_cred, body_cred) {
        (Some(_), Some(_)) => Err(ApiError::InvalidData(
            "cannot mix session Cookie and refreshToken".into(),
        )),
        (Some(cookie_tok), None) => {
            verify_cookie_mode_origin(headers, &state.config.web_origin)?;
            Ok((CredentialDelivery::Cookie, hash_token(&cookie_tok)))
        }
        (None, Some(refresh_tok)) => {
            verify_token_mode_headers(headers)?;
            Ok((CredentialDelivery::Token, hash_token(refresh_tok)))
        }
        (None, None) => {
            if has_session_cookie(headers) {
                verify_cookie_mode_origin(headers, &state.config.web_origin)?;
            }
            Err(ApiError::Unauthorized("missing session credential"))
        }
    }
}

async fn refresh_handler(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    raw_body: Bytes,
) -> ApiResult<Json<AuthTokenResponse>> {
    let parsed = parse_optional_refresh_body(&raw_body)?;
    let (delivery, cred_hash) = resolve_long_lived_credential(&state, &headers, &parsed)?;

    let now = Utc::now();
    let access_expires = now + Duration::seconds(state.config.access_token_ttl_secs);
    let (access_token, access_hash) = generate_opaque_token();

    let user_id = state
        .store
        .refresh_session_token(&cred_hash, delivery, &access_hash, access_expires, now)
        .await?
        .ok_or(ApiError::Unauthorized("invalid or expired session"))?;

    Ok(Json(AuthTokenResponse {
        user_id,
        access_token,
        expires_at: access_expires.timestamp_millis(),
        refresh_token: None,
    }))
}

async fn logout_handler(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    raw_body: Bytes,
) -> ApiResult<Response> {
    let parsed = parse_optional_refresh_body(&raw_body)?;
    let (delivery, cred_hash) = resolve_long_lived_credential(&state, &headers, &parsed)?;

    if let Some((_, session_id)) = state
        .store
        .revoke_session(&cred_hash, delivery, parsed.expected_user_id, Utc::now())
        .await?
    {
        state.events.revoke_session(session_id);
    } else {
        return Err(ApiError::Unauthorized("invalid session credential"));
    }

    let mut resp = StatusCode::NO_CONTENT.into_response();
    if delivery == CredentialDelivery::Cookie {
        let clear = build_session_clear_cookie(state.config.cookie_secure);
        resp.headers_mut().insert(
            SET_COOKIE,
            HeaderValue::from_str(&clear)
                .map_err(|_| ApiError::Internal("invalid clear Set-Cookie".into()))?,
        );
    }
    Ok(resp)
}

async fn quota_handler(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
) -> ApiResult<impl IntoResponse> {
    let auth = require_auth(&state, &headers).await?;
    let quota = state.store.get_quota(auth.user_id).await?;
    Ok(Json(quota))
}

// ---------------- Replica Handlers ----------------

async fn workspace_version_handler(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
) -> ApiResult<impl IntoResponse> {
    let auth = require_auth(&state, &headers).await?;
    Ok(Json(get_workspace_version(&state, auth.user_id).await?))
}

async fn note_version_handler(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Path(doc_id_raw): Path<String>,
) -> ApiResult<impl IntoResponse> {
    let auth = require_auth(&state, &headers).await?;
    let doc_id = parse_uuid_v7_param(&doc_id_raw)?;
    Ok(Json(get_note_version(&state, auth.user_id, doc_id).await?))
}

async fn workspace_pull_handler(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Json(req): Json<PullRequest>,
) -> ApiResult<Response> {
    let auth = require_auth(&state, &headers).await?;
    match pull_replica(&state, auth.user_id, ReplicaTarget::Workspace, req.have).await? {
        Some(bytes) => Ok(binary_response(bytes)),
        None => Ok(StatusCode::NO_CONTENT.into_response()),
    }
}

async fn note_pull_handler(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Path(doc_id_raw): Path<String>,
    Json(req): Json<PullRequest>,
) -> ApiResult<Response> {
    let auth = require_auth(&state, &headers).await?;
    let doc_id = parse_uuid_v7_param(&doc_id_raw)?;
    match pull_replica(&state, auth.user_id, ReplicaTarget::Note(doc_id), req.have).await? {
        Some(bytes) => Ok(binary_response(bytes)),
        None => Ok(StatusCode::NO_CONTENT.into_response()),
    }
}

async fn workspace_snapshot_handler(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
) -> ApiResult<Response> {
    let auth = require_auth(&state, &headers).await?;
    let bytes = snapshot_replica(&state, auth.user_id, ReplicaTarget::Workspace).await?;
    Ok(binary_response(bytes))
}

async fn note_snapshot_handler(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Path(doc_id_raw): Path<String>,
) -> ApiResult<Response> {
    let auth = require_auth(&state, &headers).await?;
    let doc_id = parse_uuid_v7_param(&doc_id_raw)?;
    let bytes = snapshot_replica(&state, auth.user_id, ReplicaTarget::Note(doc_id)).await?;
    Ok(binary_response(bytes))
}

async fn workspace_push_handler(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    body: Body,
) -> ApiResult<impl IntoResponse> {
    let auth = require_auth(&state, &headers).await?;
    let bytes = read_replica_push_body(&headers, body, state.config.max_replica_push_bytes).await?;
    let digest_hdr = require_content_digest(&headers)?;
    ContentDigest::verify_header(digest_hdr, &bytes)?;
    let version = push_replica(&state, auth.user_id, ReplicaTarget::Workspace, bytes).await?;
    Ok(Json(json!({ "version": version })))
}

async fn note_push_handler(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Path(doc_id_raw): Path<String>,
    body: Body,
) -> ApiResult<impl IntoResponse> {
    let auth = require_auth(&state, &headers).await?;
    let doc_id = parse_uuid_v7_param(&doc_id_raw)?;
    let bytes = read_replica_push_body(&headers, body, state.config.max_replica_push_bytes).await?;
    let digest_hdr = require_content_digest(&headers)?;
    ContentDigest::verify_header(digest_hdr, &bytes)?;
    let version = push_replica(&state, auth.user_id, ReplicaTarget::Note(doc_id), bytes).await?;
    Ok(Json(json!({ "version": version })))
}

// ---------------- Assets & Uploads Handlers ----------------

async fn missing_assets_handler(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Json(req): Json<MissingAssetsRequest>,
) -> ApiResult<impl IntoResponse> {
    let auth = require_auth(&state, &headers).await?;
    Ok(Json(find_missing(&state, auth.user_id, req).await?))
}

async fn create_upload_handler(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Json(req): Json<CreateUploadRequest>,
) -> ApiResult<impl IntoResponse> {
    let auth = require_auth(&state, &headers).await?;
    let res = create_upload(&state, auth.user_id, req).await?;
    Ok(Json(res))
}

async fn get_upload_handler(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Path(id_raw): Path<String>,
) -> ApiResult<impl IntoResponse> {
    let auth = require_auth(&state, &headers).await?;
    let upload_id = parse_uuid_v7_param(&id_raw)?;
    Ok(Json(get_upload(&state, auth.user_id, upload_id).await?))
}

async fn upload_part_handler(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Path((id_raw, part_number)): Path<(String, u32)>,
    body: Body,
) -> ApiResult<Response> {
    let auth = require_auth(&state, &headers).await?;
    let upload_id = parse_uuid_v7_param(&id_raw)?;
    let digest_hdr = require_content_digest(&headers)?.to_owned();

    // Check session state and partNumber bounds BEFORE buffering body (`docs/protocol.md` §分片续传).
    let expected_len = preflight_upload_part(&state, auth.user_id, upload_id, part_number).await?;

    // Acquire concurrency slot BEFORE buffering the part body (`docs/architecture.md` §资源与并发).
    let _permit = state
        .part_upload_permits
        .acquire()
        .await
        .map_err(|_| ApiError::Internal("part semaphore closed".into()))?;
    let max_part = (expected_len as usize).saturating_add(1);
    let bytes = to_bytes(body, max_part)
        .await
        .map_err(|_| ApiError::InvalidData("part body exceeds expected part length".into()))?;

    upload_part(
        &state,
        auth.user_id,
        upload_id,
        part_number,
        expected_len,
        &digest_hdr,
        bytes,
    )
    .await?;
    Ok(StatusCode::NO_CONTENT.into_response())
}

async fn complete_upload_handler(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Path(id_raw): Path<String>,
) -> ApiResult<Response> {
    let auth = require_auth(&state, &headers).await?;
    let upload_id = parse_uuid_v7_param(&id_raw)?;
    let (already_ready, view) = complete_upload(&state, auth.user_id, upload_id).await?;
    let status = if already_ready {
        StatusCode::OK
    } else {
        StatusCode::ACCEPTED
    };
    Ok((status, Json(view)).into_response())
}

async fn cancel_upload_handler(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Path(id_raw): Path<String>,
) -> ApiResult<Response> {
    let auth = require_auth(&state, &headers).await?;
    let upload_id = parse_uuid_v7_param(&id_raw)?;
    cancel_upload(&state, auth.user_id, upload_id).await?;
    Ok(StatusCode::NO_CONTENT.into_response())
}

async fn get_asset_handler(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Path(hash_raw): Path<String>,
) -> ApiResult<impl IntoResponse> {
    let auth = require_auth(&state, &headers).await?;
    let hash = AssetHash::parse(&hash_raw)?;
    Ok(Json(presign_asset(&state, auth.user_id, hash).await?))
}

async fn unused_assets_handler(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
) -> ApiResult<impl IntoResponse> {
    let auth = require_auth(&state, &headers).await?;
    Ok(Json(list_unused(&state, auth.user_id).await?))
}

async fn release_assets_handler(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Json(req): Json<ReleaseAssetsRequest>,
) -> ApiResult<Response> {
    let auth = require_auth(&state, &headers).await?;
    let (code, body) = release_assets(&state, auth.user_id, req).await?;
    let status = StatusCode::from_u16(code).unwrap_or(StatusCode::OK);
    Ok((status, Json(body)).into_response())
}

// ---------------- Purge Handler ----------------

async fn workspace_purge_handler(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Json(req): Json<PurgeWorkspaceRequest>,
) -> ApiResult<Response> {
    let auth = require_auth(&state, &headers).await?;
    let (code, body) = purge_workspace(&state, auth.user_id, req).await?;
    let status = StatusCode::from_u16(code).unwrap_or(StatusCode::OK);
    Ok((status, Json(body)).into_response())
}

// ---------------- Cloud Exports ----------------

async fn create_export_handler(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Path(doc_id): Path<String>,
    request: Result<Json<CreateExportRequest>, JsonRejection>,
) -> ApiResult<Response> {
    let auth = require_auth(&state, &headers).await?;
    let doc_id = parse_uuid_v7_param(&doc_id)?;
    let req = match request {
        Ok(Json(req)) => req,
        Err(JsonRejection::JsonSyntaxError(_) | JsonRejection::JsonDataError(_)) => {
            return Err(ApiError::InvalidData("export request".into()));
        }
        Err(rejection) => return Ok(rejection.into_response()),
    };
    let body = create_export(&state, auth.user_id, doc_id, req).await?;
    Ok((StatusCode::ACCEPTED, Json(body)).into_response())
}

async fn export_file_handler(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Path(job_id): Path<String>,
) -> ApiResult<impl IntoResponse> {
    let auth = require_auth(&state, &headers).await?;
    Ok(Json(
        crate::service::exports::download(&state, auth.user_id, parse_uuid_v7_param(&job_id)?)
            .await?,
    ))
}

async fn export_status_handler(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Path(job_id): Path<String>,
) -> ApiResult<impl IntoResponse> {
    let auth = require_auth(&state, &headers).await?;
    let job_id = parse_uuid_v7_param(&job_id)?;
    Ok(Json(state.store.get_export(auth.user_id, job_id).await?))
}
