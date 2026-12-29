use super::*;
use note_client::{MediaType, UploadPlan, original_media};
use sha2::{Digest, Sha256};
use std::{
    collections::HashSet,
    fs::{self, File},
    io::{Read, Seek, SeekFrom, Write},
    path::Path,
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
        free: &mut Option<u64>,
    ) -> Result<bool, String> {
        let required = || {
            self.host
                .with_store(self.instance, |s| Ok(s.upload_state(id, key)?.is_some()))
        };
        let (size, media) = describe(&mut File::open(path).map_err(|_| NETWORK)?)?;
        let parse = |body: &str| {
            UploadPlan::parse(body, key, size, media.as_str()).map_err(|_| NETWORK.to_owned())
        };
        let mut plan = UploadPlan::Restart;
        if let Some(ref session) = previous {
            let response = self
                .send(self.get(&format!("uploads/{session}")), NETWORK)
                .await?;
            if response.status() != StatusCode::NOT_FOUND {
                plan = parse(&response.text().await.map_err(|_| NETWORK)?)?;
            }
        }
        if matches!(plan, UploadPlan::Restart | UploadPlan::Ready) {
            if self
                .host
                .with_store(self.instance, |s| Ok(s.quota_blocked.contains(key)))?
            {
                if free.is_none() {
                    let q: Value = self
                        .response(self.get("users/me/quota"))
                        .await?
                        .json()
                        .await
                        .map_err(|_| NETWORK)?;
                    let bytes = |field: &str| q[field].as_u64().ok_or(NETWORK);
                    *free = Some(
                        bytes("quotaBytes")?
                            .saturating_sub(bytes("usedBytes")?)
                            .saturating_sub(bytes("reservedBytes")?),
                    );
                }
                if free.is_some_and(|bytes| bytes < size) {
                    return Err(format!("云端空间不足，附件需要 {size} 字节"));
                }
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
            plan = parse(&response.text().await.map_err(|_| NETWORK)?)?;
            self.host
                .with_store(self.instance, |s| Ok(s.quota_blocked.remove(key)))?;
        }
        if let UploadPlan::Send { id: session, parts } = plan {
            self.track(key, false, Some(&session.to_string()))?;
            verify(path, key).await?;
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
            plan = parse(&response.text().await.map_err(|_| NETWORK)?)?;
        }
        let confirmed = plan == UploadPlan::Ready;
        let pending = match plan {
            UploadPlan::Wait { id } => Some(id.to_string()),
            _ => None,
        };
        self.track(key, confirmed, pending.as_deref())?;
        Ok(confirmed)
    }
    async fn download_asset(&self, path: &Path, key: &str) -> Result<(), String> {
        for _ in 0..2 {
            let metadata: Value = self
                .response(self.get(&format!("assets/{key}")))
                .await?
                .json()
                .await
                .map_err(|_| NETWORK)?;
            let size = metadata["size"].as_u64().ok_or(NETWORK)?;
            let media = MediaType::parse(metadata["mediaType"].as_str().ok_or(NETWORK)?)
                .map_err(|_| NETWORK)?;
            let url = reqwest::Url::parse(metadata["url"].as_str().ok_or(NETWORK)?)
                .map_err(|_| NETWORK)?;
            if metadata["hash"] != key
                || !(1..=media.max_size_bytes()).contains(&size)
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
                    file.write_all(&chunk).map_err(|_| NETWORK)?;
                }
                if offset != size {
                    return Err(NETWORK.into());
                }
                file.sync_all().map_err(|_| NETWORK)?;
            }
            if verify(&temp, key).await != Ok((size, media)) {
                let _ = fs::remove_file(temp);
                return Err(NETWORK.into());
            }
            return self.host.with_store(self.instance, |store| {
                store.register_download(key, size, media == MediaType::Pdf)?;
                if path.try_exists()? {
                    fs::remove_file(temp)?
                } else {
                    fs::rename(temp, path)?
                }
                Ok(())
            });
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
        open: bool,
        restored: impl Fn(String),
    ) -> Result<bool, String> {
        let keys = self
            .host
            .with_store(self.instance, |s| s.required_assets(id))?;
        let course = if open {
            self.host
                .with_store(self.instance, |s| s.unregistered_course(id))?
        } else {
            None
        };
        let mut complete = true;
        let mut quota = None;
        let mut free = None;
        for hashes in keys.chunks(2048) {
            let missing = self.missing_assets(hashes).await?;
            for key in hashes {
                let Some((path, previous)) = self
                    .host
                    .with_store(self.instance, |s| s.upload_state(id, key))?
                else {
                    continue;
                };
                if course.as_ref() == Some(key) && path.is_file() {
                    if let Ok((size, MediaType::Pdf)) = verify(&path, key).await {
                        self.host
                            .with_store(self.instance, |s| s.register_pdf(key, size))?;
                        restored(key.clone());
                    } else {
                        complete = false;
                        continue;
                    }
                }
                let outcome = if missing.contains(key) {
                    self.track(key, false, previous.as_deref())?;
                    if path.is_file() {
                        self.upload(id, key, &path, previous, &mut free).await
                    } else {
                        Ok(false)
                    }
                } else {
                    self.track(key, true, None)?;
                    if open && !path.is_file() {
                        self.download_asset(&path, key).await.map(|()| {
                            restored(key.clone());
                            true
                        })
                    } else {
                        Ok(true)
                    }
                };
                match outcome {
                    Ok(true) => (),
                    Err(e) if e == UNAUTHORIZED || e == STALE => return Err(e),
                    Err(e) if e.starts_with("云端空间不足") => quota = Some(e),
                    _ => complete = false,
                }
            }
        }
        quota.map_or(Ok(complete), Err)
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
                let result: Value = response.json().await.map_err(|_| NETWORK.to_owned())?;
                if action == "release" {
                    let released: Vec<String> =
                        serde_json::from_value(result["released"].clone()).map_err(|_| NETWORK)?;
                    self.with_store(instance, |s| s.forget_released(&released))?;
                }
                Ok(result)
            })
            .await
            .ok_or(STALE)?
    }
    pub async fn sync_assets(
        &self,
        instance: Uuid,
        id: Uuid,
        download: bool,
        restored: impl Fn(String),
    ) -> Result<bool, String> {
        let remote = self.remote(instance, NETWORK)?;
        remote
            .tasks
            .run_until_cancelled(remote.assets(&id.to_string(), download, restored))
            .await
            .ok_or(STALE)?
    }
}
