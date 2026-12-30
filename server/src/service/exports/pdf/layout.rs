//! One private renderer per export. Only structured blocks and dimensions cross stdin.
use super::*;
use std::{path::PathBuf, process::Stdio, time::Duration};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    process::{Child, Command},
};

pub struct Layout(Child);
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
                let mut detail = text
                    .strip_prefix("layout failed ")
                    .unwrap_or("")
                    .split_whitespace();
                let kind = detail
                    .next()
                    .filter(|s| matches!(*s, "TypeError" | "RangeError" | "Error"));
                let location = detail
                    .next()
                    .and_then(|s| s.split_once(':'))
                    .and_then(|(l, c)| Some((l.parse::<u32>().ok()?, c.parse::<u32>().ok()?)));
                tracing::warn!(reason, ?kind, ?location, "PDF layout subprocess");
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
