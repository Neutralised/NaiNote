//! S3-compatible object storage adapter backed by `aws-sdk-s3`:
//! - explicit connect & operation timeouts
//! - atomic conditional `.nainote-bucket-owner` sentinel binding PostgreSQL `cluster_id` to S3
//! - unified single-pass `GetObject` streaming into an unlinked anonymous temporary file + read-only `Mmap`
//! - `ListMultipartUploads` listing for low-frequency stale multipart upload cleanup

use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use aws_sdk_s3::Client;
use aws_sdk_s3::config::timeout::TimeoutConfig;
use aws_sdk_s3::config::{
    BehaviorVersion, Credentials, Region, RequestChecksumCalculation, ResponseChecksumValidation,
};
use aws_sdk_s3::error::{ProvideErrorMetadata, SdkError};
use aws_sdk_s3::presigning::PresigningConfig;
use aws_sdk_s3::primitives::ByteStream;
use aws_sdk_s3::types::{CompletedMultipartUpload, CompletedPart};
use bytes::Bytes;
use chrono::{DateTime, Utc};
use memmap2::{Mmap, MmapOptions};
use serde::{Deserialize, Serialize};
use sha2::{Digest as _, Sha256};
use shared_core::{AssetHash, Uuid};
use tokio::io::AsyncWriteExt;

pub const BUCKET_OWNER_SENTINEL_KEY: &str = ".nainote-bucket-owner";
pub const DEFAULT_S3_OPERATION_TIMEOUT_SECS: u32 = 45;
const DEFAULT_S3_CONNECT_TIMEOUT: Duration = Duration::from_secs(5);

#[derive(Clone, Debug)]
pub struct ObjectHead {
    pub size: u64,
    pub etag: String,
}

#[derive(Debug)]
pub struct VerifiedObjectStream {
    pub size: u64,
    pub sha256: AssetHash,
    /// Read-only mapping over an unlinked anonymous temporary file when `size > 0`.
    pub mmap: Option<Arc<Mmap>>,
}

#[derive(Clone, Debug)]
pub struct MultipartUploadEntry {
    pub key: String,
    pub upload_id: String,
    pub initiated: Option<DateTime<Utc>>,
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct BucketOwnerDoc {
    cluster_id: Uuid,
    pub bucket_id: Uuid,
}

#[derive(Debug, thiserror::Error)]
pub enum ObjectStoreError {
    #[error("object not found")]
    NotFound,
    #[error("S3 access denied: {0}")]
    PermissionDenied(String),
    #[error(
        "S3 bucket belongs to a different PostgreSQL cluster (expected {expected}, bucket has {found})"
    )]
    BucketOwnerMismatch { expected: Uuid, found: Uuid },
    #[error("the database is already bound to a different bucket or its marker is missing")]
    BucketMismatch,
    #[error("the bucket is missing an object registered in the database or its size differs: {0}")]
    AssetMismatch(String),
    #[error("failed to read or persist the database bucket binding: {0}")]
    BindingDatabase(#[from] sqlx::Error),
    #[error(
        "S3 bucket already contains data without an owner sentinel; run `bind-bucket` explicitly"
    )]
    UnboundNonEmptyBucket,
    #[error("corrupt S3 bucket owner sentinel: {0}")]
    InvalidOwnerMarker(String),
    #[error("multipart manifest rejected by S3: {0}")]
    InvalidMultipart(String),
    #[error("S3 transient or transport error: {0}")]
    Transient(String),
}

#[async_trait]
pub trait ObjectStore: Send + Sync + 'static {
    async fn put_object(
        &self,
        key: &str,
        body: Bytes,
        content_type: &str,
    ) -> Result<String, ObjectStoreError>;

    async fn create_multipart_upload(
        &self,
        key: &str,
        content_type: &str,
    ) -> Result<String, ObjectStoreError>;

    async fn upload_part(
        &self,
        key: &str,
        upload_id: &str,
        part_number: u32,
        body: Bytes,
    ) -> Result<String, ObjectStoreError>;

    async fn complete_multipart_upload(
        &self,
        key: &str,
        upload_id: &str,
        parts: &[(u32, String)],
    ) -> Result<String, ObjectStoreError>;

    async fn abort_multipart_upload(
        &self,
        key: &str,
        upload_id: &str,
    ) -> Result<(), ObjectStoreError>;

    async fn head_object(&self, key: &str) -> Result<Option<ObjectHead>, ObjectStoreError>;

    /// Stream the full object once to compute byte length and SHA-256 while writing into an
    /// unlinked anonymous temporary file and returning a read-only `Mmap` (`None` only if empty).
    async fn stream_for_verification(
        &self,
        key: &str,
    ) -> Result<VerifiedObjectStream, ObjectStoreError>;

    async fn delete_object(&self, key: &str) -> Result<(), ObjectStoreError>;

    async fn presign_get(
        &self,
        key: &str,
        start: std::time::SystemTime,
        ttl_secs: u64,
    ) -> Result<String, ObjectStoreError>;

    async fn list_multipart_uploads(
        &self,
        prefix: &str,
    ) -> Result<Vec<MultipartUploadEntry>, ObjectStoreError>;
}

#[derive(Clone, Debug)]
pub struct S3Config {
    pub endpoint: String,
    pub public_endpoint: Option<String>,
    pub region: String,
    pub bucket: String,
    pub access_key_id: String,
    pub secret_access_key: String,
    pub operation_timeout: Duration,
}

pub struct S3ObjectStore {
    client: Client,
    presign_client: Client,
    bucket: String,
}

impl S3Config {
    pub fn client(&self) -> Client {
        build_s3_client(
            self.endpoint.trim_end_matches('/'),
            &self.region,
            &self.access_key_id,
            &self.secret_access_key,
            self.operation_timeout,
        )
    }
}

impl S3ObjectStore {
    pub fn new(cfg: S3Config) -> Self {
        let client = cfg.client();
        let presign_client = match cfg.public_endpoint.as_deref() {
            Some(public) if public != cfg.endpoint => build_s3_client(
                public.trim_end_matches('/'),
                &cfg.region,
                &cfg.access_key_id,
                &cfg.secret_access_key,
                cfg.operation_timeout,
            ),
            _ => client.clone(),
        };
        Self {
            client,
            presign_client,
            bucket: cfg.bucket,
        }
    }

    pub(crate) async fn read_bucket_owner(
        &self,
        cluster_id: Uuid,
    ) -> Result<Option<BucketOwnerDoc>, ObjectStoreError> {
        let out = match self
            .client
            .get_object()
            .bucket(&self.bucket)
            .key(BUCKET_OWNER_SENTINEL_KEY)
            .send()
            .await
        {
            Ok(out) => out,
            Err(err) if is_permission_denied_error(&err) => {
                return Err(ObjectStoreError::PermissionDenied(format_sdk_error(
                    "GetObject(.nainote-bucket-owner)",
                    &err,
                )));
            }
            Err(err) if is_key_not_found_error(&err) => return Ok(None),
            Err(err) => {
                return Err(ObjectStoreError::Transient(format_sdk_error(
                    "GetObject(.nainote-bucket-owner)",
                    &err,
                )));
            }
        };

        let raw = out
            .body
            .collect()
            .await
            .map_err(|e| {
                ObjectStoreError::Transient(format!("failed reading bucket owner sentinel: {e}"))
            })?
            .into_bytes();

        let parsed: BucketOwnerDoc = serde_json::from_slice(&raw)
            .map_err(|e| ObjectStoreError::InvalidOwnerMarker(e.to_string()))?;
        if parsed.cluster_id != cluster_id {
            return Err(ObjectStoreError::BucketOwnerMismatch {
                expected: cluster_id,
                found: parsed.cluster_id,
            });
        }
        Ok(Some(parsed))
    }

    pub(crate) async fn bucket_has_data(&self) -> Result<bool, ObjectStoreError> {
        let objs = self
            .client
            .list_objects_v2()
            .bucket(&self.bucket)
            .max_keys(1)
            .send()
            .await
            .map_err(|err| {
                if is_permission_denied_error(&err) {
                    ObjectStoreError::PermissionDenied(format_sdk_error("ListObjectsV2", &err))
                } else {
                    ObjectStoreError::Transient(format_sdk_error("ListObjectsV2", &err))
                }
            })?;
        if !objs.contents().is_empty() {
            return Ok(true);
        }

        let mpus = self
            .client
            .list_multipart_uploads()
            .bucket(&self.bucket)
            .max_uploads(1)
            .send()
            .await
            .map_err(|err| {
                if is_permission_denied_error(&err) {
                    ObjectStoreError::PermissionDenied(format_sdk_error(
                        "ListMultipartUploads",
                        &err,
                    ))
                } else {
                    ObjectStoreError::Transient(format_sdk_error("ListMultipartUploads", &err))
                }
            })?;
        Ok(!mpus.uploads().is_empty())
    }

    pub(crate) async fn bucket_exists(&self) -> Result<bool, ObjectStoreError> {
        match self.client.head_bucket().bucket(&self.bucket).send().await {
            Ok(_) => Ok(true),
            Err(err) if is_not_found_error(&err) => Ok(false),
            Err(err) if is_permission_denied_error(&err) => Err(
                ObjectStoreError::PermissionDenied(format_sdk_error("HeadBucket", &err)),
            ),
            Err(err) => Err(ObjectStoreError::Transient(format_sdk_error(
                "HeadBucket",
                &err,
            ))),
        }
    }
}

fn build_s3_client(
    endpoint: &str,
    region: &str,
    access_key_id: &str,
    secret_access_key: &str,
    operation_timeout: Duration,
) -> Client {
    let op_timeout = operation_timeout.max(Duration::from_secs(1));
    let timeout_cfg = TimeoutConfig::builder()
        .connect_timeout(DEFAULT_S3_CONNECT_TIMEOUT.min(op_timeout))
        .operation_attempt_timeout(op_timeout)
        .operation_timeout(op_timeout)
        .build();
    let creds = Credentials::new(
        access_key_id.to_owned(),
        secret_access_key.to_owned(),
        None,
        None,
        "nainote-static",
    );
    let conf = aws_sdk_s3::Config::builder()
        .behavior_version(BehaviorVersion::latest())
        .region(Region::new(region.to_owned()))
        .endpoint_url(endpoint)
        .force_path_style(true)
        .timeout_config(timeout_cfg)
        .request_checksum_calculation(RequestChecksumCalculation::WhenRequired)
        .response_checksum_validation(ResponseChecksumValidation::WhenRequired)
        .credentials_provider(creds)
        .build();
    Client::from_conf(conf)
}

fn sdk_http_status<E>(err: &SdkError<E>) -> Option<u16> {
    err.raw_response().map(|resp| resp.status().as_u16())
}

fn is_not_found_error<E>(err: &SdkError<E>) -> bool
where
    E: ProvideErrorMetadata,
{
    matches!(
        err.code(),
        Some("NotFound" | "NoSuchKey" | "NoSuchUpload" | "NoSuchBucket")
    ) || sdk_http_status(err) == Some(404)
}

fn is_key_not_found_error<E>(err: &SdkError<E>) -> bool
where
    E: ProvideErrorMetadata,
{
    match err.code() {
        Some("NoSuchKey" | "NotFound") => true,
        None => sdk_http_status(err) == Some(404), // HEAD may omit the error code.
        _ => false,
    }
}

fn is_permission_denied_error<E>(err: &SdkError<E>) -> bool
where
    E: ProvideErrorMetadata,
{
    matches!(
        err.code(),
        Some(
            "AccessDenied"
                | "AccountProblem"
                | "AllAccessDisabled"
                | "InvalidAccessKeyId"
                | "SignatureDoesNotMatch"
        )
    ) || matches!(sdk_http_status(err), Some(401 | 403))
}

fn is_conditional_conflict_error<E>(err: &SdkError<E>) -> bool
where
    E: ProvideErrorMetadata,
{
    matches!(
        err.code(),
        Some("PreconditionFailed" | "ConditionalRequestConflict")
    ) || matches!(sdk_http_status(err), Some(409 | 412))
}

fn format_sdk_error<E>(op: &str, err: &SdkError<E>) -> String
where
    E: ProvideErrorMetadata + std::fmt::Display,
{
    let code = err.code().unwrap_or("unknown");
    let msg = err.message().unwrap_or("");
    let status = sdk_http_status(err).unwrap_or(0);
    format!("{op} failed (HTTP {status}, code={code}): {msg} ({err})")
}

fn to_chrono(dt: aws_sdk_s3::primitives::DateTime) -> Option<DateTime<Utc>> {
    DateTime::from_timestamp(dt.secs(), dt.subsec_nanos())
}

/// Map a completed, immutable anonymous temporary file read-only into virtual memory.
///
/// Confines `memmap2::MmapOptions::map` `unsafe` strictly to an unlinked `tempfile::tempfile()`
/// after all bytes have been written and flushed.
#[allow(unsafe_code)]
fn mmap_readonly_tempfile(file: &std::fs::File) -> std::io::Result<Arc<Mmap>> {
    // SAFETY: `file` was created via `tempfile::tempfile()` (unlinked / `O_TMPFILE`), so no
    // external process can open, mutate, or truncate it by path, and all writes have completed
    // and flushed before this read-only mapping is constructed.
    let mmap = unsafe { MmapOptions::new().map(file)? };
    Ok(Arc::new(mmap))
}

impl S3ObjectStore {
    pub(crate) async fn ensure_bucket(&self) -> Result<(), ObjectStoreError> {
        if self.bucket_exists().await? {
            return Ok(());
        }

        match self
            .client
            .create_bucket()
            .bucket(&self.bucket)
            .send()
            .await
        {
            Ok(_) => Ok(()),
            Err(err)
                if matches!(
                    err.code(),
                    Some("BucketAlreadyOwnedByYou" | "BucketAlreadyExists")
                ) || sdk_http_status(&err) == Some(409) =>
            {
                Ok(())
            }
            Err(err) if is_permission_denied_error(&err) => Err(
                ObjectStoreError::PermissionDenied(format_sdk_error("CreateBucket", &err)),
            ),
            Err(err) => Err(ObjectStoreError::Transient(format_sdk_error(
                "CreateBucket",
                &err,
            ))),
        }
    }

    pub(crate) async fn create_bucket_owner(
        &self,
        cluster_id: Uuid,
        bucket_id: Uuid,
    ) -> Result<BucketOwnerDoc, ObjectStoreError> {
        let owner = BucketOwnerDoc {
            cluster_id,
            bucket_id,
        };
        let payload = serde_json::to_vec(&owner)
            .map_err(|e| ObjectStoreError::Transient(format!("serialize bucket owner doc: {e}")))?;

        // Atomic conditional create (`If-None-Match: "*"`) so concurrent server startups
        // can never overwrite a winner's `cluster_id`.
        let put_res = self
            .client
            .put_object()
            .bucket(&self.bucket)
            .key(BUCKET_OWNER_SENTINEL_KEY)
            .if_none_match("*")
            .content_type("application/json")
            .body(ByteStream::from(payload))
            .send()
            .await;

        match put_res {
            Ok(_) => Ok(owner),
            Err(err) if is_conditional_conflict_error(&err) => {
                self.read_bucket_owner(cluster_id).await?.ok_or_else(|| {
                    ObjectStoreError::Transient("owner marker disappeared during binding".into())
                })
            }
            Err(err) if is_permission_denied_error(&err) => {
                Err(ObjectStoreError::PermissionDenied(format_sdk_error(
                    "PutObject(.nainote-bucket-owner)",
                    &err,
                )))
            }
            Err(err) => Err(ObjectStoreError::Transient(format_sdk_error(
                "PutObject(.nainote-bucket-owner)",
                &err,
            ))),
        }
    }
}

#[async_trait]
impl ObjectStore for S3ObjectStore {
    async fn put_object(
        &self,
        key: &str,
        body: Bytes,
        content_type: &str,
    ) -> Result<String, ObjectStoreError> {
        let out = self
            .client
            .put_object()
            .bucket(&self.bucket)
            .key(key)
            .content_type(content_type)
            .body(ByteStream::from(body))
            .send()
            .await
            .map_err(|err| ObjectStoreError::Transient(format_sdk_error("PutObject", &err)))?;

        out.e_tag()
            .filter(|s| !s.is_empty())
            .map(ToOwned::to_owned)
            .ok_or_else(|| ObjectStoreError::Transient("S3 PutObject response missing ETag".into()))
    }

    async fn create_multipart_upload(
        &self,
        key: &str,
        content_type: &str,
    ) -> Result<String, ObjectStoreError> {
        let out = self
            .client
            .create_multipart_upload()
            .bucket(&self.bucket)
            .key(key)
            .content_type(content_type)
            .send()
            .await
            .map_err(|err| {
                ObjectStoreError::Transient(format_sdk_error("CreateMultipartUpload", &err))
            })?;

        out.upload_id()
            .filter(|s| !s.is_empty())
            .map(ToOwned::to_owned)
            .ok_or_else(|| {
                ObjectStoreError::Transient(
                    "S3 CreateMultipartUpload response missing UploadId".into(),
                )
            })
    }

    async fn upload_part(
        &self,
        key: &str,
        upload_id: &str,
        part_number: u32,
        body: Bytes,
    ) -> Result<String, ObjectStoreError> {
        let part_num = i32::try_from(part_number).map_err(|_| {
            ObjectStoreError::InvalidMultipart(format!("invalid partNumber {part_number}"))
        })?;
        let out = self
            .client
            .upload_part()
            .bucket(&self.bucket)
            .key(key)
            .upload_id(upload_id)
            .part_number(part_num)
            .body(ByteStream::from(body))
            .send()
            .await
            .map_err(|err| ObjectStoreError::Transient(format_sdk_error("UploadPart", &err)))?;

        out.e_tag()
            .filter(|s| !s.is_empty())
            .map(ToOwned::to_owned)
            .ok_or_else(|| {
                ObjectStoreError::Transient("S3 UploadPart response missing ETag".into())
            })
    }

    async fn complete_multipart_upload(
        &self,
        key: &str,
        upload_id: &str,
        parts: &[(u32, String)],
    ) -> Result<String, ObjectStoreError> {
        let mut sorted = parts.to_vec();
        sorted.sort_by_key(|(n, _)| *n);

        let mut completed_parts = Vec::with_capacity(sorted.len());
        for (part_number, etag) in sorted {
            let part_num = i32::try_from(part_number).map_err(|_| {
                ObjectStoreError::InvalidMultipart(format!("invalid partNumber {part_number}"))
            })?;
            completed_parts.push(
                CompletedPart::builder()
                    .part_number(part_num)
                    .e_tag(etag)
                    .build(),
            );
        }

        let manifest = CompletedMultipartUpload::builder()
            .set_parts(Some(completed_parts))
            .build();

        let out = self
            .client
            .complete_multipart_upload()
            .bucket(&self.bucket)
            .key(key)
            .upload_id(upload_id)
            .multipart_upload(manifest)
            .send()
            .await
            .map_err(|err| {
                let status = sdk_http_status(&err);
                let is_manifest_err = matches!(
                    err.code(),
                    Some(
                        "NoSuchUpload"
                            | "InvalidPart"
                            | "InvalidPartOrder"
                            | "EntityTooSmall"
                            | "MalformedXML"
                            | "InvalidRequest"
                    )
                ) || matches!(status, Some(400 | 404));
                let detail = format_sdk_error("CompleteMultipartUpload", &err);
                if is_manifest_err {
                    ObjectStoreError::InvalidMultipart(detail)
                } else {
                    ObjectStoreError::Transient(detail)
                }
            })?;

        Ok(out.e_tag().unwrap_or_default().to_owned())
    }

    async fn abort_multipart_upload(
        &self,
        key: &str,
        upload_id: &str,
    ) -> Result<(), ObjectStoreError> {
        match self
            .client
            .abort_multipart_upload()
            .bucket(&self.bucket)
            .key(key)
            .upload_id(upload_id)
            .send()
            .await
        {
            Ok(_) => Ok(()),
            Err(err) if is_not_found_error(&err) => Ok(()),
            Err(err) => Err(ObjectStoreError::Transient(format_sdk_error(
                "AbortMultipartUpload",
                &err,
            ))),
        }
    }

    async fn head_object(&self, key: &str) -> Result<Option<ObjectHead>, ObjectStoreError> {
        match self
            .client
            .head_object()
            .bucket(&self.bucket)
            .key(key)
            .send()
            .await
        {
            Ok(out) => {
                let size = u64::try_from(out.content_length().unwrap_or(0)).unwrap_or(0);
                let etag = out.e_tag().unwrap_or_default().to_owned();
                Ok(Some(ObjectHead { size, etag }))
            }
            Err(err) if is_key_not_found_error(&err) => Ok(None),
            Err(err) => Err(ObjectStoreError::Transient(format_sdk_error(
                "HeadObject",
                &err,
            ))),
        }
    }

    async fn stream_for_verification(
        &self,
        key: &str,
    ) -> Result<VerifiedObjectStream, ObjectStoreError> {
        let mut out = self
            .client
            .get_object()
            .bucket(&self.bucket)
            .key(key)
            .send()
            .await
            .map_err(|err| {
                if is_key_not_found_error(&err) {
                    ObjectStoreError::NotFound
                } else {
                    ObjectStoreError::Transient(format_sdk_error("GetObject", &err))
                }
            })?;

        let std_file = tempfile::tempfile().map_err(|e| {
            ObjectStoreError::Transient(format!("failed to create anonymous tempfile: {e}"))
        })?;
        let mut tmp_file = tokio::fs::File::from_std(std_file);

        let mut hasher = Sha256::new();
        let mut size: u64 = 0;

        while let Some(chunk) = out.body.try_next().await.map_err(|e| {
            ObjectStoreError::Transient(format!("GetObject stream read failed: {e}"))
        })? {
            size = size.saturating_add(chunk.len() as u64);
            hasher.update(&chunk);
            tmp_file.write_all(&chunk).await.map_err(|e| {
                ObjectStoreError::Transient(format!("anonymous tempfile write failed: {e}"))
            })?;
        }

        let mmap = if size > 0 {
            tmp_file.flush().await.map_err(|e| {
                ObjectStoreError::Transient(format!("anonymous tempfile flush failed: {e}"))
            })?;
            let std_file = tmp_file.into_std().await;
            let mapped = tokio::task::spawn_blocking(move || mmap_readonly_tempfile(&std_file))
                .await
                .map_err(|e| ObjectStoreError::Transient(format!("mmap join error: {e}")))?
                .map_err(|e| {
                    ObjectStoreError::Transient(format!("anonymous tempfile mmap failed: {e}"))
                })?;
            Some(mapped)
        } else {
            None
        };

        let digest_arr: [u8; 32] = hasher.finalize().into();
        Ok(VerifiedObjectStream {
            size,
            sha256: AssetHash::from_bytes(digest_arr),
            mmap,
        })
    }

    async fn delete_object(&self, key: &str) -> Result<(), ObjectStoreError> {
        match self
            .client
            .delete_object()
            .bucket(&self.bucket)
            .key(key)
            .send()
            .await
        {
            Ok(_) => Ok(()),
            Err(err) if is_key_not_found_error(&err) => Ok(()),
            Err(err) => Err(ObjectStoreError::Transient(format_sdk_error(
                "DeleteObject",
                &err,
            ))),
        }
    }

    async fn presign_get(
        &self,
        key: &str,
        start: std::time::SystemTime,
        ttl_secs: u64,
    ) -> Result<String, ObjectStoreError> {
        let presign_cfg = PresigningConfig::builder()
            .start_time(start)
            .expires_in(Duration::from_secs(ttl_secs))
            .build()
            .map_err(|e| {
                ObjectStoreError::Transient(format!("invalid presigning duration: {e}"))
            })?;
        let req = self
            .presign_client
            .get_object()
            .bucket(&self.bucket)
            .key(key)
            .presigned(presign_cfg)
            .await
            .map_err(|e| ObjectStoreError::Transient(format!("presign GetObject failed: {e}")))?;
        Ok(req.uri().to_owned())
    }

    async fn list_multipart_uploads(
        &self,
        prefix: &str,
    ) -> Result<Vec<MultipartUploadEntry>, ObjectStoreError> {
        let mut results = Vec::new();
        let mut key_marker: Option<String> = None;
        let mut upload_id_marker: Option<String> = None;

        loop {
            let mut req = self
                .client
                .list_multipart_uploads()
                .bucket(&self.bucket)
                .prefix(prefix);
            if let Some(ref km) = key_marker {
                req = req.key_marker(km);
            }
            if let Some(ref um) = upload_id_marker {
                req = req.upload_id_marker(um);
            }

            let out = req.send().await.map_err(|err| {
                ObjectStoreError::Transient(format_sdk_error("ListMultipartUploads", &err))
            })?;

            for u in out.uploads() {
                if let (Some(key), Some(upload_id)) = (u.key(), u.upload_id()) {
                    results.push(MultipartUploadEntry {
                        key: key.to_owned(),
                        upload_id: upload_id.to_owned(),
                        initiated: u.initiated().copied().and_then(to_chrono),
                    });
                }
            }

            if out.is_truncated() == Some(true) {
                let next_km = out.next_key_marker().map(ToOwned::to_owned);
                let next_um = out.next_upload_id_marker().map(ToOwned::to_owned);
                if next_km.is_none() && next_um.is_none() {
                    break;
                }
                key_marker = next_km;
                upload_id_marker = next_um;
            } else {
                break;
            }
        }

        Ok(results)
    }
}
