//! NaiNote backend library: replica sync, S3 resumable uploads & verification,
//! attachment quota/retention lifecycle, and WebSocket notifications.

#![deny(unsafe_code)]

pub mod auth;
pub mod cache;
pub mod error;
pub mod http;
pub mod object_store;
pub mod service;
pub mod store;
pub mod ws;

use shared_core::{Uuid, VersionVector, WireVersion, WorkspaceReplica};

use crate::auth::hash_password;
use crate::error::ApiResult;
use crate::object_store::{ObjectStore, ObjectStoreError, S3ObjectStore};
use crate::store::PgStore;

/// Bind once before serving requests or starting workers. S3 and PostgreSQL each
/// use a conditional write, so a restart after the first write can finish safely.
pub async fn bind_storage(
    db: &PgStore,
    s3: &S3ObjectStore,
    allow_existing: bool,
) -> Result<(), ObjectStoreError> {
    let cluster_id = db.cluster_id();
    let expected_bucket = db.bucket_id().await?;
    let first_start = expected_bucket.is_none() && !allow_existing;
    if first_start {
        s3.ensure_bucket().await?;
    } else if !s3.bucket_exists().await? {
        return Err(ObjectStoreError::BucketMismatch);
    }

    // Check emptiness before reading the marker. A concurrent first start can
    // make the bucket nonempty by writing the very marker we need to adopt.
    let already_populated = first_start && s3.bucket_has_data().await?;
    let owner = match s3.read_bucket_owner(cluster_id).await? {
        Some(owner) => {
            if expected_bucket.is_none() {
                verify_registered_assets(db, s3).await?;
            }
            owner
        }
        None if already_populated => return Err(ObjectStoreError::UnboundNonEmptyBucket),
        None if expected_bucket.is_some() && !allow_existing => {
            return Err(ObjectStoreError::BucketMismatch);
        }
        None => {
            if allow_existing && !s3.bucket_has_data().await? {
                return Err(ObjectStoreError::BucketMismatch);
            }
            let registered = verify_registered_assets(db, s3).await?;
            if allow_existing && registered == 0 {
                return Err(ObjectStoreError::BucketMismatch);
            }
            let candidate = expected_bucket.unwrap_or_else(Uuid::now_v7);
            s3.create_bucket_owner(cluster_id, candidate).await?
        }
    };

    // A conditional put can return another instance's winning bucket ID.
    match expected_bucket {
        Some(expected) if owner.bucket_id == expected => Ok(()),
        None if db.bind_bucket(owner.bucket_id).await? => Ok(()),
        _ => Err(ObjectStoreError::BucketMismatch),
    }
}

async fn verify_registered_assets(
    db: &PgStore,
    s3: &S3ObjectStore,
) -> Result<usize, ObjectStoreError> {
    use futures_util::TryStreamExt;
    let mut assets = db.registered_objects();
    let mut count = 0;
    while let Some((key, size)) = assets.try_next().await? {
        if s3
            .head_object(&key)
            .await?
            .is_none_or(|head| head.size != size as u64)
        {
            return Err(ObjectStoreError::AssetMismatch(key));
        }
        count += 1;
    }
    Ok(count)
}

pub const DEFAULT_QUOTA_BYTES: i64 = 2 * 1024 * 1024 * 1024;

/// Provision a new user account together with its cloud-initialized `WorkspaceReplica`.
pub async fn provision_user(
    store: &PgStore,
    email: &str,
    password: &str,
    quota_bytes: i64,
) -> ApiResult<Uuid> {
    let trimmed = email.trim();
    if trimmed.is_empty() {
        return Err(crate::error::ApiError::InvalidData("empty email".into()));
    }
    let password_hash = hash_password(password.to_owned()).await?;
    let ws = WorkspaceReplica::new_cloud()?;
    let init_update = ws.updates_since(&VersionVector::new())?;
    let version = WireVersion::from_vv(&ws.version())?;
    store
        .create_user(trimmed, &password_hash, quota_bytes, &init_update, &version)
        .await
}
