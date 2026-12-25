//! Account-scoped cloud export jobs. Status reads never fetch frozen snapshots.

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use shared_core::{AssetHash, Uuid};
use sqlx::Row;

use super::{PgStore, parse_hash_bytes};
use crate::error::{ApiError, ApiResult};

#[derive(Clone, Copy, Debug, Deserialize, Serialize, sqlx::Type)]
#[serde(rename_all = "snake_case")]
#[sqlx(type_name = "text", rename_all = "snake_case")]
pub enum ExportFormat {
    Pdf,
    MarkdownZip,
}

impl ExportFormat {
    fn media_type(self) -> &'static str {
        match self {
            Self::Pdf => "application/pdf",
            Self::MarkdownZip => "application/zip",
        }
    }
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ExportJob {
    pub job_id: Uuid,
    pub format: ExportFormat,
    #[serde(flatten)]
    pub status: ExportStatus,
}

#[derive(Serialize)]
#[serde(
    tag = "status",
    rename_all = "lowercase",
    rename_all_fields = "camelCase"
)]
pub enum ExportStatus {
    Queued,
    Running,
    Completed {
        size: i64,
        hash: AssetHash,
        media_type: &'static str,
        #[serde(with = "chrono::serde::ts_milliseconds")]
        expires_at: DateTime<Utc>,
    },
    Failed {
        error_code: String,
    },
    Cancelled,
}

impl PgStore {
    pub async fn get_export(&self, user_id: Uuid, job_id: Uuid) -> ApiResult<ExportJob> {
        let row = sqlx::query(
            "SELECT format, status, error_code, size_bytes, sha256, expires_at
             FROM exports WHERE user_id = $1 AND id = $2",
        )
        .bind(user_id)
        .bind(job_id)
        .fetch_optional(&self.pool)
        .await?
        .ok_or(ApiError::NotFound)?;

        let format: ExportFormat = row.try_get("format")?;
        let status = match row.try_get::<&str, _>("status")? {
            "queued" => ExportStatus::Queued,
            "running" => ExportStatus::Running,
            "completed" => ExportStatus::Completed {
                size: row.try_get("size_bytes")?,
                hash: parse_hash_bytes(row.try_get("sha256")?)?,
                media_type: format.media_type(),
                expires_at: row.try_get("expires_at")?,
            },
            "failed" => ExportStatus::Failed {
                error_code: row.try_get("error_code")?,
            },
            "cancelled" => ExportStatus::Cancelled,
            other => {
                return Err(ApiError::Internal(format!(
                    "unknown export status: {other}"
                )));
            }
        };
        Ok(ExportJob {
            job_id,
            format,
            status,
        })
    }
}
