//! Authentication helpers: Argon2id password hashing, SHA-256 credential digests,
//! `HttpOnly` session cookies, and `Origin` / `Sec-Fetch-*` mode isolation guards.

use argon2::Argon2;
use argon2::password_hash::rand_core::OsRng;
use argon2::password_hash::{PasswordHash, PasswordHasher, PasswordVerifier, SaltString};
use axum::http::HeaderMap;
use axum::http::header::{AUTHORIZATION, COOKIE, ORIGIN};
use base64::Engine as _;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use rand::RngCore;
use sha2::{Digest as _, Sha256};

use crate::error::{ApiError, ApiResult};

pub const SESSION_COOKIE_NAME: &str = "nainote_session";

pub async fn hash_password(password: String) -> ApiResult<String> {
    if password.is_empty() {
        return Err(ApiError::InvalidData("empty password".into()));
    }
    tokio::task::spawn_blocking(move || {
        let salt = SaltString::generate(&mut OsRng);
        Argon2::default()
            .hash_password(password.as_bytes(), &salt)
            .map(|h| h.to_string())
            .map_err(|e| ApiError::Internal(format!("argon2 hash failed: {e}")))
    })
    .await
    .map_err(|e| ApiError::Internal(format!("argon2 join error: {e}")))?
}

pub async fn verify_password(password: String, password_hash: String) -> ApiResult<bool> {
    tokio::task::spawn_blocking(move || {
        let Ok(parsed) = PasswordHash::new(&password_hash) else {
            return Ok(false);
        };
        Ok(Argon2::default()
            .verify_password(password.as_bytes(), &parsed)
            .is_ok())
    })
    .await
    .map_err(|e| ApiError::Internal(format!("argon2 join error: {e}")))?
}

/// Generate a 256-bit CSPRNG token and its SHA-256 storage digest.
pub fn generate_opaque_token() -> (String, [u8; 32]) {
    let mut raw = [0u8; 32];
    rand::thread_rng().fill_bytes(&mut raw);
    let token = URL_SAFE_NO_PAD.encode(raw);
    let hash = hash_token(&token);
    (token, hash)
}

pub fn hash_token(token: &str) -> [u8; 32] {
    let sum = Sha256::digest(token.as_bytes());
    let mut out = [0u8; 32];
    out.copy_from_slice(&sum);
    out
}

pub fn build_session_set_cookie(token: &str, max_age_secs: i64, secure: bool) -> String {
    let secure_attr = if secure { "; Secure" } else { "" };
    format!(
        "{SESSION_COOKIE_NAME}={token}; Path=/api/v1/auth; Max-Age={max_age_secs}; HttpOnly; SameSite=Strict{secure_attr}"
    )
}

pub fn build_session_clear_cookie(secure: bool) -> String {
    let secure_attr = if secure { "; Secure" } else { "" };
    format!(
        "{SESSION_COOKIE_NAME}=; Path=/api/v1/auth; Max-Age=0; HttpOnly; SameSite=Strict{secure_attr}"
    )
}

pub fn extract_session_cookie(headers: &HeaderMap) -> Option<String> {
    for val in headers.get_all(COOKIE) {
        let Ok(s) = val.to_str() else {
            continue;
        };
        for pair in s.split(';') {
            let trimmed = pair.trim();
            if let Some(v) = trimmed.strip_prefix(SESSION_COOKIE_NAME)
                && let Some(token) = v.strip_prefix('=')
                && !token.is_empty()
            {
                return Some(token.to_owned());
            }
        }
    }
    None
}

pub fn has_session_cookie(headers: &HeaderMap) -> bool {
    extract_session_cookie(headers).is_some()
}

/// Enforce browser `cookie` mode Origin exact match (`protocol.md` §会话).
pub fn verify_cookie_mode_origin(headers: &HeaderMap, allowed_origin: &str) -> ApiResult<()> {
    let Some(origin) = headers.get(ORIGIN).and_then(|v| v.to_str().ok()) else {
        return Err(ApiError::Forbidden("missing Origin header"));
    };
    if origin == "null" || origin != allowed_origin {
        return Err(ApiError::Forbidden("Origin mismatch"));
    }
    Ok(())
}

/// Enforce native `token` mode header isolation: reject browser `Origin`, `Sec-Fetch-*`,
/// or session cookies so web scripts cannot downgrade `/auth/login` to obtain a `refreshToken`.
pub fn verify_token_mode_headers(headers: &HeaderMap) -> ApiResult<()> {
    if headers.contains_key(ORIGIN) {
        return Err(ApiError::Forbidden(
            "token mode rejects requests carrying Origin",
        ));
    }
    for name in headers.keys() {
        if name.as_str().starts_with("sec-fetch-") {
            return Err(ApiError::Forbidden(
                "token mode rejects browser Sec-Fetch-* requests",
            ));
        }
    }
    if has_session_cookie(headers) {
        return Err(ApiError::Forbidden(
            "token mode rejects requests carrying session cookie",
        ));
    }
    Ok(())
}

pub fn extract_bearer_token(headers: &HeaderMap) -> ApiResult<String> {
    let header = headers
        .get(AUTHORIZATION)
        .and_then(|v| v.to_str().ok())
        .ok_or(ApiError::Unauthorized("missing Authorization header"))?;
    let token = header
        .strip_prefix("Bearer ")
        .map(str::trim)
        .filter(|t| !t.is_empty())
        .ok_or(ApiError::Unauthorized("invalid Bearer token"))?;
    Ok(token.to_owned())
}
