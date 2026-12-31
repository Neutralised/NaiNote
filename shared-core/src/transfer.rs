//! Decisions shared by the three client transports. No network or filesystem I/O.
use crate::{AssetHash, DEFAULT_PART_SIZE, Error, MediaType, Result, UploadLayout, Uuid};
use serde::{Deserialize, Serialize};

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Session {
    status: String,
    error_code: Option<String>,
    upload_id: Option<Uuid>,
    part_size: Option<u64>,
    part_count: Option<u32>,
    completed_parts: Option<Vec<u32>>,
    asset: Option<Original>,
}
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Original {
    hash: AssetHash,
    size: u64,
    media_type: MediaType,
}

/// Originals have already passed import validation. MIME metadata from file pickers
/// is optional, so recover the upload declaration from the first 12 bytes.
pub fn original_media(prefix: &[u8], size: u64) -> Result<MediaType> {
    let media = if prefix.starts_with(b"\x89PNG\r\n\x1a\n") {
        MediaType::Png
    } else if prefix.starts_with(&[0xff, 0xd8]) {
        MediaType::Jpeg
    } else if prefix.starts_with(b"RIFF") && prefix.get(8..12) == Some(b"WEBP") {
        MediaType::Webp
    } else {
        MediaType::Pdf
    };
    UploadLayout::new(media, size, DEFAULT_PART_SIZE)?;
    Ok(media)
}

#[derive(Serialize, Debug, PartialEq)]
#[serde(tag = "action", rename_all = "lowercase")]
pub enum UploadPlan {
    Ready,
    Restart,
    Failed,
    Invalid,
    Wait { id: Uuid },
    Send { id: Uuid, parts: Vec<Part> },
}
#[derive(Serialize, Debug, PartialEq)]
pub struct Part {
    pub number: u32,
    pub offset: u64,
    pub length: u64,
}

impl UploadPlan {
    pub fn parse(body: &str, hash: &str, size: u64, media: &str, resuming: bool) -> Result<Self> {
        let invalid = || Error::Invalid("upload response");
        let session: Session = serde_json::from_str(body).map_err(|_| invalid())?;
        let media = MediaType::parse(media)?;
        let hash = AssetHash::parse(hash)?;
        let layout = UploadLayout::new(media, size, DEFAULT_PART_SIZE)?;
        let id = || session.upload_id.ok_or_else(invalid);
        match session.status.as_str() {
            "ready" if resuming => Ok(Self::Restart),
            "ready" => {
                let asset = session.asset.ok_or_else(invalid)?;
                if (asset.hash, asset.size, asset.media_type) != (hash, size, media) {
                    return Err(invalid());
                }
                Ok(Self::Ready)
            }
            "cancelled" | "expired" => Ok(Self::Restart),
            "failed" => Ok(match session.error_code.as_deref() {
                Some("INVALID_ASSET_FORMAT") => Self::Invalid,
                _ => Self::Failed,
            }),
            "completing" | "verifying" => Ok(Self::Wait { id: id()? }),
            "uploading" => {
                let done = session.completed_parts.ok_or_else(invalid)?;
                if session.part_size != Some(layout.part_size())
                    || session.part_count != Some(layout.part_count())
                    || done.iter().any(|&n| n == 0 || n > layout.part_count())
                {
                    return Err(invalid());
                }
                let mut parts = Vec::new();
                for number in 1..=layout.part_count() {
                    if !done.contains(&number) {
                        let (offset, length) = layout.part_bounds(number)?;
                        parts.push(Part {
                            number,
                            offset,
                            length,
                        });
                    }
                }
                Ok(Self::Send { id: id()?, parts })
            }
            _ => Err(invalid()),
        }
    }
    pub fn json(body: &str, hash: &str, size: u64, media: &str, resuming: bool) -> Result<String> {
        serde_json::to_string(&Self::parse(body, hash, size, media, resuming)?)
            .map_err(|_| Error::Invalid("upload plan"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn historical_success_is_not_a_receipt_and_content_errors_are_permanent() {
        let hash = "ab".repeat(32);
        let parse =
            |body, resuming| UploadPlan::parse(body, &hash, 100, "application/pdf", resuming);
        let old = r#"{"status":"ready"}"#;
        assert_eq!(parse(old, true).unwrap(), UploadPlan::Restart);
        assert!(parse(old, false).is_err());
        for (code, expected) in [
            ("INVALID_ASSET_FORMAT", UploadPlan::Invalid),
            ("INVALID_DATA", UploadPlan::Failed),
            ("STORAGE_ERROR", UploadPlan::Failed),
        ] {
            let body = serde_json::json!({"status":"failed","errorCode":code}).to_string();
            assert_eq!(
                UploadPlan::parse(&body, &hash, 100, "application/pdf", true).unwrap(),
                expected
            );
        }
    }
    #[test]
    fn resume_only_missing_parts_and_bind_ready_to_original() {
        let id = Uuid::now_v7();
        let hash = "ab".repeat(32);
        let parse = |v: serde_json::Value| {
            UploadPlan::parse(
                &v.to_string(),
                &hash,
                DEFAULT_PART_SIZE * 2 + 10,
                "application/pdf",
                false,
            )
        };
        let mut session = serde_json::json!({"uploadId":id,"status":"uploading","partSize":DEFAULT_PART_SIZE,"partCount":3,"completedParts":[2]});
        assert_eq!(
            parse(session.clone()).unwrap(),
            UploadPlan::Send {
                id,
                parts: vec![
                    Part {
                        number: 1,
                        offset: 0,
                        length: DEFAULT_PART_SIZE
                    },
                    Part {
                        number: 3,
                        offset: DEFAULT_PART_SIZE * 2,
                        length: 10
                    }
                ]
            }
        );
        session["partCount"] = 2.into();
        assert!(parse(session).is_err());
        assert!(parse(serde_json::json!({"status":"ready","asset":{"hash":"ef".repeat(32),"size":DEFAULT_PART_SIZE*2+10,"mediaType":"application/pdf"}})).is_err());
    }
}
