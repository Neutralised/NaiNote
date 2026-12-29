//! One private renderer per export. Only structured blocks and dimensions cross stdin.
use super::*;
use serde::{Deserialize, Serialize};
use shared_core::markdown::Block;
use std::{path::PathBuf, process::Stdio, time::Duration};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    process::{Child, Command},
};

pub struct Layout(Child);
#[derive(Deserialize)]
pub struct Positions {
    pub headings: Vec<String>,
    pub links: Vec<(usize, String, f64, f64, f64, f64)>,
    pub anchors: Vec<(usize, f64, f64)>,
    pub pictures: Vec<(usize, usize, f64, f64, f64, f64)>,
}
#[derive(Serialize)]
struct Request<'a> {
    blocks: Vec<Paragraph<'a>>,
    targets: HashSet<&'a str>,
    images: HashMap<AssetHash, [u32; 2]>,
    size: Point,
    reflow: bool,
}
#[derive(Serialize)]
struct Paragraph<'a> {
    kind: &'a str,
    text: &'a str,
    style: &'a serde_json::Value,
    checked: bool,
    emoji: bool,
    spans: &'a [shared_core::markdown::Span],
}
pub fn request(
    blocks: &[Block],
    pictures: &HashMap<AssetHash, picture::Picture>,
    destinations: &HashMap<String, Option<Ref>>,
    size: Point,
    reflow: bool,
) -> Result<Vec<u8>> {
    // Send only the visible destinations referenced by this chapter.
    let mut targets = HashSet::new();
    let mut images = HashMap::new();
    for b in blocks {
        targets.extend(projection::internal_links(b).filter(|key| destinations.contains_key(*key)));
        // Ink geometry is rendered by Rust. Avoid duplicating it in the child heap.
        if b.kind == "imageBlock" {
            let hash = projection::hash(b)?;
            images.insert(
                hash,
                pictures
                    .get(&hash)
                    .ok_or(RenderError::InvalidOriginal)?
                    .size,
            );
        }
    }
    let blocks = blocks
        .iter()
        .map(|b| Paragraph {
            kind: &b.kind,
            text: &b.text,
            style: &b.style,
            checked: b.checked,
            emoji: b.emoji,
            spans: &b.spans,
        })
        .collect();
    let data = serde_json::to_vec(&Request {
        targets,
        blocks,
        images,
        size,
        reflow,
    })
    .map_err(fail)?;
    if data.len() > 64 << 20 {
        return Err(fail("chapter too large"));
    }
    Ok(data)
}
impl Layout {
    pub fn start() -> Result<Self> {
        let dir = std::env::var_os("NAINOTE_PDF_LAYOUT")
            .map(PathBuf::from)
            .unwrap_or_else(|| {
                PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../target/pdf-layout")
            });
        let dir = dunce::canonicalize(dir).map_err(fail)?;
        let mut permit = std::ffi::OsString::from("--allow-fs-read=");
        permit.push(&dir);
        // Resolve against the parent's trusted PATH before clearing the child environment.
        let executable = std::env::var_os("PATH")
            .and_then(|paths| {
                std::env::split_paths(&paths)
                    .filter(|p| p.is_absolute())
                    .map(|p| p.join(if cfg!(windows) { "node.exe" } else { "node" }))
                    .find(|p| p.is_file())
            })
            .ok_or_else(|| fail("Node.js not installed"))?;
        let mut command = Command::new(executable);
        command.env_clear();
        // Windows needs SystemRoot to initialise the runtime's system libraries.
        #[cfg(windows)]
        command.env(
            "SystemRoot",
            std::env::var_os("SystemRoot").ok_or_else(|| fail("missing Windows system root"))?,
        );
        let mut child = command
            .current_dir(&dir)
            .args(["--permission", "--max-old-space-size=384"])
            .arg(permit)
            .arg(dir.join("layout.cjs"))
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true)
            .spawn()
            .map_err(fail)?;
        let mut errors = child.stderr.take().unwrap();
        // Drain independently so even a runtime crash cannot block stdout. Never
        // log the raw stack trace: it can contain note text and local paths.
        tokio::spawn(async move {
            let mut prefix = Vec::new();
            if let Err(error) = (&mut errors).take(8192).read_to_end(&mut prefix).await {
                tracing::warn!(%error,"reading layout diagnostics failed");
            }
            if !prefix.is_empty() {
                let text = String::from_utf8_lossy(&prefix);
                let reason = [
                    "ERR_ACCESS_DENIED",
                    "ENOENT",
                    "MODULE_NOT_FOUND",
                    "bad option",
                    "heap out of memory",
                    "layout failed",
                ]
                .into_iter()
                .find(|code| text.contains(code))
                .unwrap_or("runtime diagnostic");
                tracing::warn!(reason, "PDF layout subprocess");
                if let Err(error) = tokio::io::copy(&mut errors, &mut tokio::io::sink()).await {
                    tracing::warn!(%error,"draining layout diagnostics failed");
                }
            }
        });
        Ok(Self(child))
    }
    pub async fn render(&mut self, data: Vec<u8>) -> Result<(Vec<u8>, Vec<u8>)> {
        tokio::time::timeout(Duration::from_secs(90), async {
            let input = self.0.stdin.as_mut().unwrap();
            input.write_u32(data.len() as u32).await.map_err(fail)?;
            input.write_all(&data).await.map_err(fail)?;
            drop(data);
            let output = self.0.stdout.as_mut().unwrap();
            let metadata = frame(output, 16 << 20).await?;
            let pdf = frame(output, 128 << 20).await?;
            Ok((metadata, pdf))
        })
        .await
        .map_err(|_| fail("chapter layout timed out"))?
    }
    pub async fn finish(mut self) -> Result<()> {
        let status = tokio::time::timeout(Duration::from_secs(5), self.0.wait())
            .await
            .map_err(|_| fail("layout shutdown timed out"))??;
        if !status.success() {
            return Err(fail("layout process failed"));
        }
        Ok(())
    }
}
async fn frame(pipe: &mut tokio::process::ChildStdout, max: usize) -> Result<Vec<u8>> {
    let n = pipe.read_u32().await.map_err(fail)? as usize;
    if n == 0 || n > max {
        return Err(fail("invalid layout frame"));
    }
    let mut bytes = vec![0; n];
    pipe.read_exact(&mut bytes).await.map_err(fail)?;
    Ok(bytes)
}
