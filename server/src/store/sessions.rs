//! PostgreSQL user accounts, browser/native sessions, access tokens, and quota queries.

use chrono::{DateTime, Utc};
use shared_core::{AssetHash, Uuid, WireVersion};

use crate::error::{ApiError, ApiResult};
use crate::store::{
    AuthenticatedToken, CreateSessionParams, CredentialDelivery, PgStore, QuotaInfo, UserAuthRecord,
};

impl PgStore {
    pub async fn create_user(
        &self,
        email: &str,
        password_hash: &str,
        quota_bytes: i64,
        workspace_init_update: &[u8],
        workspace_version: &WireVersion,
    ) -> ApiResult<Uuid> {
        if quota_bytes < 0 {
            return Err(ApiError::InvalidData("negative quota_bytes".into()));
        }
        let user_id = Uuid::now_v7();
        let workspace_replica_id = Uuid::now_v7();
        let version_json = serde_json::to_value(workspace_version)
            .map_err(|e| ApiError::Internal(e.to_string()))?;
        let update_len = i32::try_from(workspace_init_update.len())
            .map_err(|_| ApiError::InvalidData("workspace init update too large".into()))?;
        let update_hash = AssetHash::digest(workspace_init_update);

        let mut tx = self.pool.begin().await?;

        let insert_res = sqlx::query(
            "INSERT INTO users (id, email, password_hash, quota_bytes) \
             VALUES ($1, $2, $3, $4)",
        )
        .bind(user_id)
        .bind(email)
        .bind(password_hash)
        .bind(quota_bytes)
        .execute(&mut *tx)
        .await;

        if let Err(sqlx::Error::Database(db_err)) = &insert_res
            && db_err.code().as_deref() == Some("23505")
        {
            return Err(ApiError::InvalidData("email is already registered".into()));
        }
        insert_res?;

        sqlx::query(
            "INSERT INTO replicas (id, user_id, kind, doc_id, initialized, paused, head_position, version) \
             VALUES ($1, $2, 'workspace', NULL, TRUE, FALSE, 1, $3)",
        )
        .bind(workspace_replica_id)
        .bind(user_id)
        .bind(&version_json)
        .execute(&mut *tx)
        .await?;

        sqlx::query(
            "INSERT INTO updates (replica_id, position, byte_length, sha256, data) \
             VALUES ($1, 1, $2, $3, $4)",
        )
        .bind(workspace_replica_id)
        .bind(update_len)
        .bind(update_hash.as_bytes().as_slice())
        .bind(workspace_init_update)
        .execute(&mut *tx)
        .await?;

        tx.commit().await?;
        Ok(user_id)
    }

    pub async fn find_user_by_email(&self, email: &str) -> ApiResult<Option<UserAuthRecord>> {
        let row: Option<(Uuid, String)> =
            sqlx::query_as("SELECT id, password_hash FROM users WHERE email = $1")
                .bind(email)
                .fetch_optional(&self.pool)
                .await?;
        Ok(row.map(|(user_id, password_hash)| UserAuthRecord {
            user_id,
            password_hash,
        }))
    }

    pub async fn create_session(&self, params: CreateSessionParams<'_>) -> ApiResult<Uuid> {
        let session_id = Uuid::now_v7();
        let mut tx = self.pool.begin().await?;

        sqlx::query(
            "INSERT INTO sessions \
             (id, user_id, device_name, credential_delivery, credential_hash, expires_at) \
             VALUES ($1, $2, $3, $4, $5, $6)",
        )
        .bind(session_id)
        .bind(params.user_id)
        .bind(params.device_name)
        .bind(params.delivery.as_str())
        .bind(params.credential_hash.as_slice())
        .bind(params.session_expires_at)
        .execute(&mut *tx)
        .await?;

        sqlx::query(
            "INSERT INTO access_tokens (token_hash, session_id, expires_at) \
             VALUES ($1, $2, $3)",
        )
        .bind(params.access_token_hash.as_slice())
        .bind(session_id)
        .bind(params.access_expires_at)
        .execute(&mut *tx)
        .await?;

        tx.commit().await?;
        Ok(session_id)
    }

    pub async fn authenticate_token(
        &self,
        token_hash: &[u8; 32],
        now: DateTime<Utc>,
    ) -> ApiResult<Option<AuthenticatedToken>> {
        let row: Option<(Uuid, Uuid, String, DateTime<Utc>)> = sqlx::query_as(
            "SELECT s.user_id, s.id, s.credential_delivery, t.expires_at \
             FROM access_tokens t \
             JOIN sessions s ON s.id = t.session_id \
             WHERE t.token_hash = $1 \
               AND t.expires_at > $2 \
               AND s.revoked_at IS NULL \
               AND s.expires_at > $2",
        )
        .bind(token_hash.as_slice())
        .bind(now)
        .fetch_optional(&self.pool)
        .await?;

        let Some((user_id, session_id, delivery_raw, token_expires_at)) = row else {
            return Ok(None);
        };
        let delivery = CredentialDelivery::parse(&delivery_raw).ok_or_else(|| {
            ApiError::Internal(format!("unknown credential_delivery: {delivery_raw}"))
        })?;

        Ok(Some(AuthenticatedToken {
            user_id,
            session_id,
            delivery,
            token_expires_at,
        }))
    }

    pub async fn refresh_session_token(
        &self,
        credential_hash: &[u8; 32],
        expected_delivery: CredentialDelivery,
        new_access_token_hash: &[u8; 32],
        new_access_expires_at: DateTime<Utc>,
        now: DateTime<Utc>,
    ) -> ApiResult<Option<Uuid>> {
        let mut tx = self.pool.begin().await?;

        type SessionLockRow = (Uuid, Uuid, String, DateTime<Utc>, Option<DateTime<Utc>>);
        let row: Option<SessionLockRow> = sqlx::query_as(
            "SELECT id, user_id, credential_delivery, expires_at, revoked_at \
                 FROM sessions \
                 WHERE credential_hash = $1 \
                 FOR UPDATE",
        )
        .bind(credential_hash.as_slice())
        .fetch_optional(&mut *tx)
        .await?;

        let Some((session_id, user_id, delivery_raw, expires_at, revoked_at)) = row else {
            return Ok(None);
        };
        if delivery_raw != expected_delivery.as_str() || revoked_at.is_some() || expires_at <= now {
            return Ok(None);
        }

        // Prune only expired tokens for this session so concurrent in-flight requests
        // using a still-valid access token do not fail spuriously during refresh.
        sqlx::query("DELETE FROM access_tokens WHERE session_id = $1 AND expires_at <= $2")
            .bind(session_id)
            .bind(now)
            .execute(&mut *tx)
            .await?;

        sqlx::query(
            "INSERT INTO access_tokens (token_hash, session_id, expires_at) \
             VALUES ($1, $2, $3)",
        )
        .bind(new_access_token_hash.as_slice())
        .bind(session_id)
        .bind(new_access_expires_at)
        .execute(&mut *tx)
        .await?;

        tx.commit().await?;
        Ok(Some(user_id))
    }

    pub async fn revoke_session(
        &self,
        credential_hash: &[u8; 32],
        expected_delivery: CredentialDelivery,
        now: DateTime<Utc>,
    ) -> ApiResult<Option<(Uuid, Uuid)>> {
        let mut tx = self.pool.begin().await?;

        let row: Option<(Uuid, Uuid, String, Option<DateTime<Utc>>)> = sqlx::query_as(
            "SELECT id, user_id, credential_delivery, revoked_at \
             FROM sessions \
             WHERE credential_hash = $1 \
             FOR UPDATE",
        )
        .bind(credential_hash.as_slice())
        .fetch_optional(&mut *tx)
        .await?;

        let Some((session_id, user_id, delivery_raw, revoked_at)) = row else {
            return Ok(None);
        };
        if delivery_raw != expected_delivery.as_str() {
            return Ok(None);
        }

        if revoked_at.is_none() {
            sqlx::query("UPDATE sessions SET revoked_at = $2 WHERE id = $1")
                .bind(session_id)
                .bind(now)
                .execute(&mut *tx)
                .await?;
        }
        sqlx::query("DELETE FROM access_tokens WHERE session_id = $1")
            .bind(session_id)
            .execute(&mut *tx)
            .await?;

        tx.commit().await?;
        Ok(Some((user_id, session_id)))
    }

    pub async fn get_quota(&self, user_id: Uuid) -> ApiResult<QuotaInfo> {
        let row: Option<(i64, i64, i64)> = sqlx::query_as(
            "SELECT quota_bytes, used_bytes, reserved_bytes FROM users WHERE id = $1",
        )
        .bind(user_id)
        .fetch_optional(&self.pool)
        .await?;

        let Some((quota_bytes, used_bytes, reserved_bytes)) = row else {
            return Err(ApiError::NotFound);
        };
        Ok(QuotaInfo {
            quota_bytes,
            used_bytes,
            reserved_bytes,
        })
    }
}
