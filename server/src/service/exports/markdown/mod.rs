mod pdf;
use super::{Exporter, FrozenNote, RenderError};
use crate::store::ExportFormat;
use shared_export::Archive;
use std::{fs::File, io::BufWriter, sync::Arc};

type Result<T> = std::result::Result<T, RenderError>;
fn error(e: impl std::fmt::Display) -> RenderError {
    RenderError::Render(e.to_string())
}
pub struct MarkdownZip;
#[async_trait::async_trait]
impl Exporter for MarkdownZip {
    fn format(&self) -> ExportFormat {
        ExportFormat::MarkdownZip
    }
    async fn render(&self, input: FrozenNote) -> Result<File> {
        let running = Arc::new(());
        let lease = Arc::downgrade(&running);
        let (input, plan) = input
            .render_blocking(|input| {
                let plan = input.project()?;
                Ok((input, plan))
            })
            .await?;
        let mut archive = Archive::new(BufWriter::new(tempfile::tempfile()?));
        for &hash in &plan.images {
            let bytes = input.original(hash).await?;
            archive = input
                .compute(move || {
                    archive.image(hash, &bytes)?;
                    Ok(archive)
                })
                .await?;
        }
        let (mut archive, originals) = input
            .compute(move || Ok(archive.compose(plan, || lease.upgrade().is_none())?))
            .await?;
        for (hash, pages) in originals {
            let lease = Arc::downgrade(&running);
            let bytes = input.original(hash).await?;
            archive = input
                .compute(move || {
                    pdf::render(bytes, &pages, lease, |page, png, warn| {
                        Ok(archive.background(page, png, warn)?)
                    })?;
                    Ok(archive)
                })
                .await?;
        }
        input
            .render_blocking(move |input| {
                archive
                    .finish(input.note.id(), &input.title, &input.version, false)?
                    .into_inner()
                    .map_err(|e| RenderError::Output(e.into_error()))
            })
            .await
    }
}
