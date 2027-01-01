use super::*;
use note_client::{MediaType, UploadPlan, original_media};
use sha2::{Digest, Sha256};
use std::{
    collections::{HashMap, HashSet},
    fs::{self, File},
    io::{Read, Seek, SeekFrom, Write},
    path::{Path, PathBuf},
    time::Duration,
};

fn describe(file: &mut File) -> Result<(u64, MediaType), String> {
    let size = file.metadata().map_err(|_| NETWORK)?.len();
    let mut head = [0; 12];
    file.read_exact(&mut head).map_err(|_| NETWORK)?;
    Ok((size, original_media(&head, size).map_err(|_| NETWORK)?))
}
async fn verify(path: &Path, key: &str) -> Result<(u64, MediaType), String> {
    let path = path.to_owned();
    let key = key.to_owned();
    tokio::task::spawn_blocking(move || {
        let mut file = File::open(path).map_err(|_| NETWORK)?;
        let (size, media) = describe(&mut file)?;
        file.rewind().map_err(|_| NETWORK)?;
        let mut sha = Sha256::new();
        std::io::copy(&mut file, &mut sha).map_err(|_| NETWORK)?;
        if format!("{:x}", sha.finalize()) != key {
            return Err(NETWORK.to_owned());
        }
        Ok((size, media))
    })
    .await
    .map_err(|_| NETWORK)?
}

impl Remote<'_> {
    async fn response(&self, request: RequestBuilder) -> Result<Response, String> {
        let response = self.send(request, NETWORK).await?;
        if !response.status().is_success() {
            return Err(NETWORK.into());
        }
        Ok(response)
    }
    fn track(&self, key: &str, confirmed: bool, upload: Option<&str>) -> Result<(), String> {
        self.host
            .with_store(self.instance, |s| s.track_asset(key, confirmed, upload))
    }
    async fn upload(
        &self,
        id: &str,
        key: &str,
        path: &Path,
        previous: Option<String>,
        capacity: &mut Option<u64>,
    ) -> Result<bool, String> {
        let required = || {
            self.host
                .with_store(self.instance, |s| Ok(s.upload_state(id, key)?.is_some()))
        };
        let (size, media) = describe(&mut File::open(path).map_err(|_| NETWORK)?)?;
        let parse = |body: &str, resuming| {
            UploadPlan::parse(body, key, size, media.as_str(), resuming)
                .map_err(|_| NETWORK.to_owned())
        };
        let mut plan = UploadPlan::Restart;
        if let Some(ref session) = previous {
            let response = self
                .send(self.get(&format!("uploads/{session}")), NETWORK)
                .await?;
            if response.status() != StatusCode::NOT_FOUND {
                plan = parse(&response.text().await.map_err(|_| NETWORK)?, true)?;
            }
        }
        let create = plan == UploadPlan::Restart;
        if create {
            if self
                .host
                .with_store(self.instance, |s| Ok(s.quota_blocked.contains(key)))?
            {
                if capacity.is_none() {
                    let q: Value = self
                        .response(self.get("users/me/quota"))
                        .await?
                        .json()
                        .await
                        .map_err(|_| NETWORK)?;
                    let bytes = |field: &str| q[field].as_u64().ok_or(NETWORK);
                    // A matching session may already be included in reserved bytes.
                    let reserved = bytes("reservedBytes")?;
                    *capacity = Some(
                        bytes("quotaBytes")?
                            .saturating_sub(bytes("usedBytes")?)
                            .saturating_sub(reserved)
                            .max(reserved),
                    );
                }
                if capacity.is_some_and(|bytes| bytes < size) {
                    return Err(format!("云端空间不足，附件需要 {size} 字节"));
                }
            }
            if verify(path, key).await? != (size, media) {
                return Err(NETWORK.into());
            }
            if !required()? {
                return Ok(true);
            }
            let request = self
                .post("uploads")
                .json(&json!({"hash":key,"mediaType":media,"size":size}));
            let response = self.send(request, NETWORK).await?;
            if !response.status().is_success() {
                if response.status() != StatusCode::PAYLOAD_TOO_LARGE
                    || response.json::<Value>().await.map_err(|_| NETWORK)?["code"]
                        != "QUOTA_EXCEEDED"
                {
                    return Err(NETWORK.into());
                }
                self.host.with_store(self.instance, |s| {
                    Ok(s.quota_blocked.insert(key.to_owned()))
                })?;
                return Err(format!("云端空间不足，附件需要 {size} 字节"));
            }
            plan = parse(&response.text().await.map_err(|_| NETWORK)?, false)?;
            self.host
                .with_store(self.instance, |s| Ok(s.quota_blocked.remove(key)))?;
        }
        if let UploadPlan::Send { id: session, parts } = plan {
            self.track(key, false, Some(&session.to_string()))?;
            if !create && !parts.is_empty() {
                verify(path, key).await?;
            }
            let mut file = File::open(path).map_err(|_| NETWORK)?;
            for part in parts {
                if !required()? {
                    return Ok(true);
                }
                file.seek(SeekFrom::Start(part.offset))
                    .map_err(|_| NETWORK)?;
                let mut bytes = vec![0; part.length as usize];
                file.read_exact(&mut bytes).map_err(|_| NETWORK)?;
                let request = self
                    .host
                    .client
                    .put(format!(
                        "{}/api/v1/uploads/{session}/parts/{}",
                        self.host.origin, part.number
                    ))
                    .bearer_auth(&self.token)
                    .timeout(Duration::from_secs(120))
                    .header("Content-Type", "application/octet-stream")
                    .header(
                        "Content-Digest",
                        ContentDigest::of(&bytes).to_header_value(),
                    )
                    .body(bytes);
                self.response(request).await?;
            }
            if !required()? {
                return Ok(true);
            }
            let response = self
                .response(self.post(&format!("uploads/{session}/complete")))
                .await?;
            plan = parse(&response.text().await.map_err(|_| NETWORK)?, false)?;
        }
        let confirmed = plan == UploadPlan::Ready;
        let pending = match plan {
            UploadPlan::Invalid => return Err("附件格式无效，无法上传".into()),
            UploadPlan::Wait { id } => Some(id.to_string()),
            _ => None,
        };
        self.track(key, confirmed, pending.as_deref())?;
        Ok(confirmed)
    }
    async fn download_asset(&self, path: &Path, key: &str) -> Result<(), String> {
        let (temp, size, media) = self
            .download_file(path, key, || async {
                let info: Value = self
                    .response(self.get(&format!("assets/{key}")))
                    .await?
                    .json()
                    .await
                    .map_err(|_| NETWORK)?;
                let limit = MediaType::parse(info["mediaType"].as_str().ok_or(NETWORK)?)
                    .map_err(|_| NETWORK)?
                    .max_size_bytes();
                if !(1..=limit).contains(&info["size"].as_u64().ok_or(NETWORK)?) {
                    return Err(NETWORK.into());
                }
                Ok(info)
            })
            .await?;
        let media = MediaType::parse(&media).map_err(|_| NETWORK)?;
        if verify(&temp, key).await != Ok((size, media)) {
            let _ = fs::remove_file(temp);
            return Err(NETWORK.into());
        }
        self.host.with_store(self.instance, |store| {
            store.register_download(key, size, media == MediaType::Pdf)?;
            fs::rename(temp, path)?;
            Ok(())
        })
    }
    // Keep a contiguous private prefix. Each caller validates its own metadata and
    // verifies the finished bytes before publishing them.
    pub(super) async fn download_file<F: std::future::Future<Output = Result<Value, String>>>(
        &self,
        path: &Path,
        key: &str,
        metadata: impl Fn() -> F,
    ) -> Result<(PathBuf, u64, String), String> {
        for _ in 0..2 {
            let metadata = metadata().await?;
            let size = metadata["size"].as_u64().ok_or(NETWORK)?;
            let media = metadata["mediaType"].as_str().ok_or(NETWORK)?;
            let now = std::time::UNIX_EPOCH
                .elapsed()
                .map_err(|_| NETWORK)?
                .as_millis();
            if u128::from(metadata["expiresAt"].as_u64().ok_or(NETWORK)?) <= now {
                continue;
            }
            let url = reqwest::Url::parse(metadata["url"].as_str().ok_or(NETWORK)?)
                .map_err(|_| NETWORK)?;
            if metadata["hash"] != key
                || !(url.scheme() == "https"
                    || (url.scheme() == "http"
                        && matches!(url.host_str(), Some("127.0.0.1" | "localhost"))))
            {
                return Err(NETWORK.into());
            }
            let temp = path.with_extension(format!("{size}.part"));
            let mut offset = fs::metadata(&temp).map_or(0, |m| m.len());
            if offset > size {
                fs::remove_file(&temp).map_err(|_| NETWORK)?;
                offset = 0;
            }
            if offset < size {
                let mut request = self.host.client.get(url).timeout(Duration::from_secs(300));
                if offset != 0 {
                    request = request.header("Range", format!("bytes={offset}-"));
                }
                let mut response = request.send().await.map_err(|_| NETWORK)?;
                match response.status() {
                    StatusCode::FORBIDDEN | StatusCode::UNAUTHORIZED => continue,
                    StatusCode::OK => offset = 0,
                    StatusCode::PARTIAL_CONTENT
                        if response
                            .headers()
                            .get("Content-Range")
                            .and_then(|v| v.to_str().ok())
                            == Some(&format!("bytes {offset}-{}/{size}", size - 1)) =>
                    {
                        ()
                    }
                    _ => return Err(NETWORK.into()),
                }
                let mut file = File::options()
                    .create(true)
                    .write(true)
                    .truncate(offset == 0)
                    .append(offset > 0)
                    .open(&temp)
                    .map_err(|_| NETWORK)?;
                while let Some(chunk) = response.chunk().await.map_err(|_| NETWORK)? {
                    offset += chunk.len() as u64;
                    if offset > size {
                        return Err(NETWORK.into());
                    }
                    file.write_all(&chunk)
                        .map_err(|e| format!("无法写入下载文件：{e}"))?;
                }
                if offset != size {
                    return Err(NETWORK.into());
                }
                file.sync_all().map_err(|_| NETWORK)?;
            }
            return Ok((temp, size, media.to_owned()));
        }
        Err(NETWORK.into())
    }
    async fn missing_assets(&self, hashes: &[String]) -> Result<HashSet<String>, String> {
        #[derive(serde::Deserialize)]
        struct Missing {
            missing: HashSet<String>,
        }
        let result: Missing = self
            .response(self.post("assets/missing").json(&json!({"hashes":hashes})))
            .await?
            .json()
            .await
            .map_err(|_| NETWORK)?;
        Ok(result.missing)
    }
    async fn assets(
        &self,
        id: &str,
        mode: AssetMode,
        restored: impl Fn(String),
    ) -> Result<bool, String> {
        let mut keys = self
            .host
            .with_store(self.instance, |s| s.required_assets(id))?;
        if let AssetMode::Repair(selected) = &mode {
            keys.retain(|k| selected.contains(k));
        }
        let manual = mode == AssetMode::Manual;
        let open = manual || mode == AssetMode::Open;
        let course = if open {
            self.host
                .with_store(self.instance, |s| s.unregistered_course(id))?
        } else {
            None
        };
        let mut checked = HashMap::new();
        let mut complete = true;
        let mut failure = None;
        let mut capacity = None;
        for hashes in keys.chunks(2048) {
            let missing = if manual {
                HashSet::new()
            } else {
                self.missing_assets(hashes).await?
            };
            let mut verifying = Vec::new();
            for key in hashes {
                let Some((path, previous)) = self
                    .host
                    .with_store(self.instance, |s| s.upload_state(id, key))?
                else {
                    continue;
                };
                let mut available = path.is_file();
                if available && (manual || course.as_ref() == Some(key)) {
                    match verify(&path, key).await {
                        Ok((size, MediaType::Pdf)) if course.as_ref() == Some(key) => {
                            self.host
                                .with_store(self.instance, |s| s.register_pdf(key, size))?;
                            restored(key.clone());
                        }
                        Ok(_) => (),
                        Err(_) => available = false,
                    }
                }
                if manual && available {
                    checked.insert(key, true);
                    continue;
                }
                let outcome = if missing.contains(key) {
                    self.track(key, false, previous.as_deref())?;
                    if available {
                        self.upload(id, key, &path, previous, &mut capacity).await
                    } else {
                        Ok(false)
                    }
                } else {
                    if open && !available {
                        self.download_asset(&path, key).await.map(|()| {
                            restored(key.clone());
                            true
                        })
                    } else {
                        self.track(key, true, None)?;
                        Ok(true)
                    }
                };
                match outcome {
                    Err(e) if e == UNAUTHORIZED || e == STALE => return Err(e),
                    Err(e) if e.starts_with("云端空间不足") || e.starts_with("附件格式无效") => {
                        failure = Some(e)
                    }
                    result if manual => {
                        checked.insert(key, result == Ok(true));
                    }
                    Ok(true) => (),
                    Ok(false) if available && matches!(mode, AssetMode::Repair(_)) => {
                        verifying.push(key.clone())
                    }
                    _ => complete = false,
                }
            }
            if !verifying.is_empty() {
                for delay in [500, 1000, 2000, 4000] {
                    tokio::time::sleep(Duration::from_millis(delay)).await;
                    let missing = self.missing_assets(&verifying).await?;
                    for key in &verifying {
                        if !missing.contains(key) {
                            self.track(key, true, None)?;
                        }
                    }
                    verifying.retain(|key| missing.contains(key));
                    if verifying.is_empty() {
                        break;
                    }
                }
                complete &= verifying.is_empty();
            }
        }
        if manual {
            let current = self
                .host
                .with_store(self.instance, |s| s.required_assets(id))?;
            if current.iter().any(|k| !checked.contains_key(k)) {
                return Err("笔记已更新，请重新下载附件".into());
            }
            return Ok(current.iter().all(|k| checked[k]));
        }
        failure.map_or(Ok(complete), Err)
    }
}
impl Accounts {
    pub async fn asset_management(
        &self,
        instance: Uuid,
        action: &str,
        id: Option<Uuid>,
        body: Option<Value>,
    ) -> Result<Value, String> {
        let remote = self.remote(instance, NETWORK)?;
        remote
            .tasks
            .run_until_cancelled(async {
                let request = match action {
                    "quota" => remote.get("users/me/quota"),
                    "unused" => remote.get("assets/unused"),
                    "release" => remote.post("assets/release").json(&body.ok_or(NETWORK)?),
                    "clear" => {
                        let id = id.ok_or(NETWORK)?.to_string();
                        let keys = self.with_store(instance, |s| s.cache_candidates(&id))?;
                        let mut available = HashSet::new();
                        for hashes in keys.chunks(2048) {
                            let missing = remote.missing_assets(hashes).await?;
                            available
                                .extend(hashes.iter().filter(|k| !missing.contains(*k)).cloned());
                        }
                        return self
                            .with_store(instance, |s| Ok(json!(s.clear_cache(&id, &available)?)));
                    }
                    _ => return Err(NETWORK.into()),
                };
                let response = remote.send(request, NETWORK).await?;
                if response.status() == StatusCode::CONFLICT {
                    return Err("VERSION_CHANGED".into());
                }
                if !response.status().is_success() {
                    return Err(NETWORK.into());
                }
                response.json().await.map_err(|_| NETWORK.to_owned())
            })
            .await
            .ok_or(STALE)?
    }
    pub async fn sync_assets(
        &self,
        instance: Uuid,
        id: Uuid,
        mode: AssetMode,
        restored: impl Fn(String),
    ) -> Result<bool, String> {
        let remote = self.remote(instance, NETWORK)?;
        remote
            .tasks
            .run_until_cancelled(remote.assets(&id.to_string(), mode, restored))
            .await
            .ok_or(STALE)?
    }
}
