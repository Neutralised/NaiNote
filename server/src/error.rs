//! Typed `/api/v1` protocol errors mapped to exact HTTP status codes and JSON payloads.

use axum::Json;
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use serde_json::{Map, Value as JsonValue, json};
use shared_core::{AssetHash, Error as CoreError, WireVersion};

pub type ApiResult<T> = std::result::Result<T, ApiError>;

#[derive(Debug, thiserror::Error)]
pub enum ApiError {
    #[error("invalid {0}")]
    InvalidData(String),

    #[error("unsupported format version: {0}")]
    UnsupportedVersion(String),

    #[error("email is already registered")]
    EmailTaken,

    #[error("authentication required")]
    Unauthorized(&'static str),

    #[error("forbidden: {0}")]
    Forbidden(&'static str),

    #[error("resource not found")]
    NotFound,
    #[error("export is not ready")]
    ExportNotReady,
    #[error("export is unavailable")]
    ExportUnavailable,

    #[error("note has not received its initial content yet")]
    DocNotInitialized,

    #[error("requestId already committed with different parameters")]
    RequestIdConflict,

    #[error("update is missing causal predecessors")]
    MissingDependencies,

    #[error("target version or scope changed")]
    VersionChanged,

    #[error("required export assets are missing")]
    MissingAssets(Vec<AssetHash>),

    #[error("upload still has unconfirmed parts")]
    MissingParts(Vec<u32>),

    #[error("part write is already in progress")]
    PartInProgress,

    #[error("part digest conflicts with existing part state")]
    PartConflict,

    #[error("upload session has transitioned to another state")]
    UploadStateChanged,

    #[error("note has been permanently deleted")]
    DocPurged { final_version: WireVersion },

    #[error("replica writes are paused pending integrity check")]
    ReplicaPaused,

    #[error("file size {size} exceeds format limit {limit}")]
    FileTooLarge { size: u64, limit: u64 },

    #[error("replica update exceeds size limit {limit}")]
    UpdateTooLarge { size: Option<u64>, limit: u64 },

    #[error("account storage quota exceeded")]
    QuotaExceeded {
        quota_bytes: i64,
        used_bytes: i64,
        reserved_bytes: i64,
        required_bytes: i64,
    },

    #[error("internal server error")]
    Internal(String),
}

impl From<CoreError> for ApiError {
    fn from(err: CoreError) -> Self {
        match err {
            CoreError::Invalid(reason) => Self::InvalidData(reason.to_owned()),
            CoreError::Immutable(field) => Self::InvalidData(format!("immutable {field}")),
            CoreError::PermissionDenied(field) => {
                Self::InvalidData(format!("client may not modify {field}"))
            }
            CoreError::WrongDocument => Self::InvalidData("wrong document identity".into()),
            CoreError::UnsupportedSchema(v) => {
                Self::UnsupportedVersion(format!("schemaVersion {v}"))
            }
            CoreError::UnsupportedFeature(f) => Self::UnsupportedVersion(f.to_owned()),
            CoreError::MissingDependencies => Self::MissingDependencies,
            CoreError::FileTooLarge { size, limit } => Self::FileTooLarge { size, limit },
            CoreError::VersionChanged => Self::VersionChanged,
            CoreError::PageNotFound(id) => Self::InvalidData(format!("page {id} not found")),
            CoreError::HiddenPage(id) => Self::InvalidData(format!("page {id} is hidden")),
            CoreError::StrokeNotFound(id) => Self::InvalidData(format!("stroke {id} not found")),
            CoreError::Loro(e) => Self::InvalidData(format!("invalid Loro payload: {e}")),
            CoreError::Encode(e) => Self::Internal(format!("Loro encode failure: {e}")),
        }
    }
}

impl From<sqlx::Error> for ApiError {
    fn from(err: sqlx::Error) -> Self {
        Self::Internal(format!("database error: {err}"))
    }
}

impl IntoResponse for ApiError {
    fn into_response(self) -> Response {
        match self {
            Self::InvalidData(msg) => (
                StatusCode::BAD_REQUEST,
                Json(json!({ "code": "INVALID_DATA", "message": msg })),
            )
                .into_response(),
            Self::UnsupportedVersion(msg) => (
                StatusCode::BAD_REQUEST,
                Json(json!({ "code": "UNSUPPORTED_VERSION", "message": msg })),
            )
                .into_response(),
            Self::EmailTaken => (
                StatusCode::CONFLICT,
                Json(json!({ "code": "EMAIL_TAKEN", "message": "email is already registered" })),
            )
                .into_response(),
            Self::Unauthorized(msg) => (
                StatusCode::UNAUTHORIZED,
                Json(json!({ "code": "UNAUTHORIZED", "message": msg })),
            )
                .into_response(),
            Self::Forbidden(msg) => (
                StatusCode::FORBIDDEN,
                Json(json!({ "code": "FORBIDDEN", "message": msg })),
            )
                .into_response(),
            Self::ExportNotReady => (
                StatusCode::CONFLICT,
                Json(json!({"code":"EXPORT_NOT_READY", "message":self.to_string()})),
            )
                .into_response(),
            Self::ExportUnavailable => (
                StatusCode::GONE,
                Json(json!({"code":"EXPORT_UNAVAILABLE", "message":self.to_string()})),
            )
                .into_response(),
            Self::NotFound => (
                StatusCode::NOT_FOUND,
                Json(json!({ "code": "NOT_FOUND", "message": "resource not found" })),
            )
                .into_response(),
            Self::DocNotInitialized => (
                StatusCode::CONFLICT,
                Json(json!({
                    "code": "DOC_NOT_INITIALIZED",
                    "message": "note has not received its initial content yet"
                })),
            )
                .into_response(),
            Self::RequestIdConflict => (
                StatusCode::CONFLICT,
                Json(json!({
                    "code": "REQUEST_ID_CONFLICT",
                    "message": "requestId was already committed with different parameters"
                })),
            )
                .into_response(),
            Self::MissingDependencies => (
                StatusCode::CONFLICT,
                Json(json!({
                    "code": "MISSING_DEPENDENCIES",
                    "message": "update is missing causal predecessors"
                })),
            )
                .into_response(),
            Self::VersionChanged => (
                StatusCode::CONFLICT,
                Json(json!({
                    "code": "VERSION_CHANGED",
                    "message": "target version or scope has changed"
                })),
            )
                .into_response(),
            Self::MissingAssets(missing) => (
                StatusCode::CONFLICT,
                Json(json!({
                    "code": "MISSING_ASSETS",
                    "message": "required export assets are missing",
                    "missing": missing,
                })),
            )
                .into_response(),
            Self::MissingParts(parts) => (
                StatusCode::CONFLICT,
                Json(json!({
                    "code": "MISSING_PARTS",
                    "message": "some parts have not been confirmed yet",
                    "missingParts": parts,
                })),
            )
                .into_response(),
            Self::PartInProgress => (
                StatusCode::CONFLICT,
                Json(json!({
                    "code": "PART_IN_PROGRESS",
                    "message": "identical part write is currently in progress"
                })),
            )
                .into_response(),
            Self::PartConflict => (
                StatusCode::CONFLICT,
                Json(json!({
                    "code": "PART_CONFLICT",
                    "message": "part digest conflicts with existing part record"
                })),
            )
                .into_response(),
            Self::UploadStateChanged => (
                StatusCode::CONFLICT,
                Json(json!({
                    "code": "UPLOAD_STATE_CHANGED",
                    "message": "upload session has moved to another state"
                })),
            )
                .into_response(),
            Self::DocPurged { final_version } => (
                StatusCode::GONE,
                Json(json!({
                    "code": "DOC_PURGED",
                    "message": "note has been permanently deleted",
                    "finalVersion": final_version,
                })),
            )
                .into_response(),
            Self::ReplicaPaused => (
                StatusCode::CONFLICT,
                Json(json!({
                    "code": "REPLICA_PAUSED",
                    "message": "replica writes are paused pending integrity recovery"
                })),
            )
                .into_response(),
            Self::FileTooLarge { size, limit } => (
                StatusCode::PAYLOAD_TOO_LARGE,
                Json(json!({
                    "code": "FILE_TOO_LARGE",
                    "message": format!("file size {size} exceeds limit {limit}"),
                    "size": size,
                    "limit": limit,
                })),
            )
                .into_response(),
            Self::UpdateTooLarge { size, limit } => {
                let mut payload = Map::new();
                payload.insert("code".into(), json!("UPDATE_TOO_LARGE"));
                payload.insert(
                    "message".into(),
                    json!("Replica update exceeds the size limit"),
                );
                if let Some(actual_size) = size {
                    payload.insert("size".into(), json!(actual_size));
                }
                payload.insert("limit".into(), json!(limit));
                (
                    StatusCode::PAYLOAD_TOO_LARGE,
                    Json(JsonValue::Object(payload)),
                )
                    .into_response()
            }
            Self::QuotaExceeded {
                quota_bytes,
                used_bytes,
                reserved_bytes,
                required_bytes,
            } => (
                StatusCode::PAYLOAD_TOO_LARGE,
                Json(json!({
                    "code": "QUOTA_EXCEEDED",
                    "message": "insufficient account storage quota",
                    "quotaBytes": quota_bytes,
                    "usedBytes": used_bytes,
                    "reservedBytes": reserved_bytes,
                    "requiredBytes": required_bytes,
                })),
            )
                .into_response(),
            Self::Internal(detail) => {
                tracing::error!(error = %detail, "internal request failure");
                (
                    StatusCode::INTERNAL_SERVER_ERROR,
                    Json(json!({
                        "code": "INTERNAL_ERROR",
                        "message": "internal server error"
                    })),
                )
                    .into_response()
            }
        }
    }
}
