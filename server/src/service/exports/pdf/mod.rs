//! Fetch pinned originals and run one isolated layout process per PDF job.
mod layout;
use super::{Exporter, FrozenNote, RenderError};
use crate::store::ExportFormat;
use shared_core::{AssetHash, ExportUnit};
use shared_export::{Projection, pdf::Book};
use std::{fs::File, sync::Arc};
type Result<T> = std::result::Result<T, RenderError>;
fn fail(e: impl ToString) -> RenderError {
    RenderError::Render(e.to_string())
}
pub struct PdfExport;
#[async_trait::async_trait]
impl Exporter for PdfExport {
    fn format(&self) -> ExportFormat {
        ExportFormat::Pdf
    }
    async fn render(&self, input: FrozenNote) -> Result<File> {
        let guard = Arc::new(());
        let alive = Arc::downgrade(&guard);
        let (input, view, images, mut book, inputs) = input
            .render_blocking(move |input| {
                let Projection {
                    view,
                    images,
                    targets,
                } = input.project()?;
                let (book, inputs) = Book::new(&view, targets, tempfile::tempfile()?, alive)?;
                Ok((input, view, images, book, inputs))
            })
            .await?;
        for (hash, indices) in inputs {
            let data = input
                .original(AssetHash::parse(&hash).map_err(fail)?)
                .await?;
            book = input
                .compute(move || {
                    book.import(hash, &hayro_syntax::Pdf::new(data).map_err(fail)?, indices)?;
                    Ok(book)
                })
                .await?;
        }
        for hash in images {
            let bytes = input.original(hash).await?;
            book = input
                .compute(move || {
                    book.picture(hash, &bytes)?;
                    Ok(book)
                })
                .await?;
        }
        let mut runner = None;
        for unit in view.units {
            match unit {
                ExportUnit::Page(p, paper) => {
                    book = input
                        .compute(move || {
                            book.page(&p, paper)?;
                            Ok(book)
                        })
                        .await?;
                }
                ExportUnit::Markdown { section, sheets } => {
                    let (next, section, sheets, size, data) = input
                        .compute(move || {
                            let (size, data) = book.prepare(&section, &sheets)?;
                            Ok((book, section, sheets, size, data))
                        })
                        .await?;
                    book = next;
                    let engine = match &mut runner {
                        Some(v) => v,
                        None => runner.insert(layout::Layout::start()?),
                    };
                    let result = engine.render(data).await?;
                    book = input
                        .compute(move || {
                            book.chapter(section, sheets, size, result)?;
                            Ok(book)
                        })
                        .await?;
                }
            }
        }
        if let Some(engine) = runner {
            engine.finish().await?;
        }
        input
            .render_blocking(move |input| Ok(book.finish(&input.title, view.bookmarks)?))
            .await
    }
}
