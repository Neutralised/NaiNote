use super::*;
use note_client::AssetHash;
use sha2::{Digest, Sha256};
use std::{fs, io, path::PathBuf, time::UNIX_EPOCH};

const UNAVAILABLE: &str = "EXPORT_UNAVAILABLE";

#[derive(serde::Deserialize)]
#[serde(rename_all = "camelCase")]
struct Product {
    hash: AssetHash,
    size: u64,
    media_type: String,
    expires_at: u64,
}

impl Product {
    fn check(&self, info: &Value) -> Result<(), String> {
        if self.size == 0
            || info["size"] != self.size
            || info["hash"] != self.hash.to_hex()
            || info["mediaType"] != self.media_type
        {
            return Err("成品信息不一致".into());
        }
        if UNIX_EPOCH.elapsed().map_err(|_| NETWORK)?.as_millis() >= self.expires_at as u128 {
            return Err(UNAVAILABLE.into());
        }
        Ok(())
    }
}

impl Remote<'_> {
    async fn export_job(&self, id: Uuid) -> Result<Value, String> {
        let response = self
            .send(self.get(&format!("exports/{id}")), NETWORK)
            .await?;
        let job: Value = if matches!(response.status(), StatusCode::GONE | StatusCode::NOT_FOUND) {
            json!({"status":"unavailable"})
        } else {
            response
                .error_for_status()
                .map_err(|_| NETWORK)?
                .json()
                .await
                .map_err(|_| NETWORK)?
        };
        let now = UNIX_EPOCH.elapsed().map_err(|_| NETWORK)?.as_millis();
        if matches!(
            job["status"].as_str(),
            Some("cancelled" | "unavailable" | "failed")
        ) || job["expiresAt"].as_u64().is_some_and(|t| t as u128 <= now)
        {
            self.host
                .with_store(self.instance, |s| Ok(s.clear_export_parts(&id.to_string())))?;
        }
        Ok(job)
    }
    async fn save_export(
        &self,
        id: Uuid,
        product: Product,
        directory: PathBuf,
    ) -> Result<Value, String> {
        let extension = match product.media_type.as_str() {
            "application/pdf" => "pdf",
            "application/zip" => "zip",
            _ => return Err(NETWORK.into()),
        };
        let base = self.host.with_store(self.instance, |store| {
            store.export_path(id, product.expires_at, &product.hash)
        })?;
        let (part, ..) = self
            .download_file(&base, &product.hash.to_hex(), || async {
                let response = self
                    .send(self.get(&format!("exports/{id}/file")), NETWORK)
                    .await?;
                if matches!(response.status(), StatusCode::NOT_FOUND | StatusCode::GONE) {
                    return Err(UNAVAILABLE.into());
                }
                let info = response
                    .error_for_status()
                    .map_err(|_| NETWORK)?
                    .json()
                    .await
                    .map_err(|_| NETWORK)?;
                product.check(&info)?;
                Ok(info)
            })
            .await?;
        // Verify in the private directory. Keep the same handle across the final status check.
        let source = part.clone();
        let mut input = tokio::task::spawn_blocking(move || -> io::Result<_> {
            use io::Seek;
            let mut input = fs::File::open(&source)?;
            let mut digest = Sha256::new();
            let length = io::copy(&mut input, &mut digest)?;
            if length != product.size || digest.finalize()[..] != product.hash.as_bytes()[..] {
                drop(input);
                let _ = fs::remove_file(source);
                return Err(io::Error::new(io::ErrorKind::InvalidData, "成品校验失败"));
            }
            input.rewind()?;
            Ok(input)
        })
        .await
        .map_err(|e| e.to_string())?
        .map_err(|e| e.to_string())?;
        let latest = self.export_job(id).await?;
        if latest["status"] != "completed"
            || latest["jobId"] != id.to_string()
            || latest["expiresAt"] != product.expires_at
        {
            return Err(UNAVAILABLE.into());
        }
        product.check(&latest)?;
        let destination = directory.join(format!("NaiNote-{}.{extension}", Uuid::now_v7()));
        let staged = tokio::task::spawn_blocking(move || -> io::Result<_> {
            fs::create_dir_all(&directory)?;
            let mut output = tempfile::NamedTempFile::new_in(directory)?;
            if io::copy(&mut input, &mut output)? != product.size {
                return Err(io::Error::other("文件长度已变化"));
            }
            output.as_file().sync_all()?;
            Ok(output)
        })
        .await
        .map_err(|e| e.to_string())?
        .map_err(|e| format!("保存文件失败：{e}"))?;
        product.check(&latest)?;
        self.host.with_store(self.instance, |_| {
            staged.persist_noclobber(&destination)?;
            let _ = fs::remove_file(part);
            Ok(json!(format!("已保存至 {}", destination.display())))
        })
    }
}

impl Accounts {
    pub async fn cloud_export(
        &self,
        instance: Uuid,
        action: &str,
        id: Uuid,
        body: Option<Value>,
        destination: Option<PathBuf>,
    ) -> Result<Value, String> {
        let remote = self.remote(instance, NETWORK)?;
        remote
            .tasks
            .run_until_cancelled(async {
                match action {
                    "submit" => {
                        let request = remote
                            .post(&format!("docs/{id}/exports"))
                            .json(&body.ok_or(NETWORK)?);
                        let response = remote.send(request, NETWORK).await?;
                        match response.status() {
                            StatusCode::ACCEPTED | StatusCode::CONFLICT | StatusCode::GONE => {
                                response.json().await.map_err(|_| NETWORK.into())
                            }
                            StatusCode::NOT_FOUND => Ok(json!({"code":"NOT_FOUND"})),
                            _ => Err(NETWORK.into()),
                        }
                    }
                    "query" => remote.export_job(id).await,
                    "download" => {
                        let product =
                            serde_json::from_value(body.ok_or(NETWORK)?).map_err(|_| NETWORK)?;
                        let result = remote
                            .save_export(id, product, destination.ok_or(NETWORK)?)
                            .await;
                        if result.as_ref().err().map(String::as_str) == Some(UNAVAILABLE) {
                            self.with_store(instance, |s| {
                                Ok(s.clear_export_parts(&id.to_string()))
                            })?;
                        }
                        result
                    }
                    _ => Err(NETWORK.into()),
                }
            })
            .await
            .ok_or(STALE)?
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::account::{Choice, Profile};
    use std::io::{BufRead, BufReader, Read, Write};

    #[test]
    fn repair_mode_accepts_the_webview_payload() {
        let key = "a".repeat(64);
        let mode: AssetMode = serde_json::from_value(json!({"repair":[key]})).unwrap();
        assert!(matches!(mode, AssetMode::Repair(keys) if keys.contains(&key)));
    }

    #[tokio::test]
    async fn windows_resumes_and_delivers_only_verified_private_exports() {
        for (media, extension, bytes) in [
            ("application/zip", "zip", "PK-test"),
            ("application/pdf", "pdf", "%PDF-test"),
        ] {
            let root = tempfile::tempdir().unwrap();
            let downloads = root.path().join("downloads");
            let server = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
            let origin = format!("http://{}", server.local_addr().unwrap());
            let accounts = Accounts::new(root.path().into(), &origin).unwrap();
            let choice = || Choice::Open {
                profile: Some(Profile {
                    user_id: Uuid::now_v7(),
                    email: "test@example.org".into(),
                }),
            };
            let session = accounts.enter(None, choice()).await.unwrap().instance;
            accounts.active.lock().unwrap().as_mut().unwrap().access = Some("token".into());
            let doc = Uuid::now_v7();
            let job = Uuid::now_v7();
            let format = if extension == "pdf" {
                "pdf"
            } else {
                "markdown_zip"
            };
            let submission = json!({"format":format,"version":{"42":"11"},"requestId":"request"});
            let expected = submission.clone();
            let product = json!({"hash":AssetHash::digest(bytes.as_bytes()), "size":bytes.len(), "mediaType":media, "expiresAt":4102444800000_i64});
            let mut info = product.clone();
            let worker = std::thread::spawn(move || {
                let path = format!("/api/v1/exports/{job}");
                let file = format!("{path}/file");
                let reply = |target: &str, status: u16, body: &str, resume: bool| {
                    let (mut socket, _) = server.accept().unwrap();
                    let mut reader = BufReader::new(&mut socket);
                    let mut headers = String::new();
                    while !headers.ends_with("\r\n\r\n") {
                        assert!(reader.read_line(&mut headers).unwrap() > 0);
                    }
                    if status == 202 || status == 409 {
                        assert!(headers.starts_with(&format!("POST {target} ")));
                        let mut received = vec![0; expected.to_string().len()];
                        reader.read_exact(&mut received).unwrap();
                        assert_eq!(
                            serde_json::from_slice::<Value>(&received).unwrap(),
                            expected
                        );
                    } else {
                        assert!(headers.starts_with(&format!("GET {target} ")));
                    }
                    assert_eq!(
                        headers
                            .to_lowercase()
                            .contains("authorization: bearer token"),
                        target.starts_with("/api/")
                    );
                    assert_eq!(headers.to_lowercase().contains("range: bytes=4-"), resume);
                    let extra = if status == 206 {
                        format!(
                            "Content-Range: bytes 4-{}/{}\r\n",
                            bytes.len() - 1,
                            bytes.len()
                        )
                    } else {
                        String::new()
                    };
                    write!(socket, "HTTP/1.1 {status} Result\r\n{extra}Content-Length: {}\r\nConnection: close\r\n\r\n{body}",body.len()).unwrap();
                };
                reply(
                    &format!("/api/v1/docs/{doc}/exports"),
                    409,
                    r#"{"code":"VERSION_CHANGED"}"#,
                    false,
                );
                reply(
                    &format!("/api/v1/docs/{doc}/exports"),
                    202,
                    &json!({"jobId":job}).to_string(),
                    false,
                );
                reply(
                    &path,
                    200,
                    &json!({"jobId":job,"status":"running","format":format}).to_string(),
                    false,
                );
                for (part, code, body, range) in [
                    ("bad", 200, "x".repeat(bytes.len()), false),
                    ("partial", 200, bytes[..4].into(), false),
                    ("expired", 403, String::new(), true),
                    ("fresh", 206, bytes[4..].into(), true),
                ] {
                    info["url"] = json!(format!("{origin}/{part}"));
                    reply(&file, 200, &info.to_string(), false);
                    reply(&format!("/{part}"), code, &body, range);
                }
                info["jobId"] = json!(job);
                info["status"] = json!("completed");
                reply(&path, 200, &info.to_string(), false);
                reply(&file, 410, "", false);
                info["url"] = json!(format!("{origin}/cancel"));
                reply(&file, 200, &info.to_string(), false);
                reply("/cancel", 200, bytes, false);
                reply(
                    &path,
                    200,
                    &json!({"jobId":job,"status":"cancelled","format":format}).to_string(),
                    false,
                );
            });
            let conflict = accounts
                .cloud_export(session, "submit", doc, Some(submission.clone()), None)
                .await
                .unwrap();
            assert_eq!(conflict["code"], "VERSION_CHANGED");
            let accepted = accounts
                .cloud_export(session, "submit", doc, Some(submission), None)
                .await
                .unwrap();
            assert_eq!(accepted["jobId"], job.to_string());
            let status = accounts
                .cloud_export(session, "query", job, None, None)
                .await
                .unwrap();
            assert_eq!(status["status"], "running");
            assert_eq!(status["format"], format);
            let download = || {
                accounts.cloud_export(
                    session,
                    "download",
                    job,
                    Some(product.clone()),
                    Some(downloads.clone()),
                )
            };
            assert!(download().await.is_err());
            assert!(download().await.is_err());
            assert!(!downloads.exists());
            download().await.unwrap();
            let output = fs::read_dir(&downloads)
                .unwrap()
                .next()
                .unwrap()
                .unwrap()
                .path();
            assert_eq!(output.extension().unwrap(), extension);
            assert_eq!(fs::read_to_string(output).unwrap(), bytes);
            assert_eq!(download().await.unwrap_err(), UNAVAILABLE);
            assert_eq!(download().await.unwrap_err(), UNAVAILABLE);
            assert_eq!(fs::read_dir(&downloads).unwrap().count(), 1);
            let path = accounts
                .with_store(session, |s| {
                    s.export_path(job, 4102444800000, &AssetHash::digest(bytes.as_bytes()))
                })
                .unwrap();
            assert_eq!(fs::read_dir(path.parent().unwrap()).unwrap().count(), 0);
            worker.join().unwrap();
            accounts.enter(Some(session), choice()).await.unwrap();
            assert_eq!(download().await.unwrap_err(), STALE);
        }
    }
}
