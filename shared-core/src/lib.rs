//! A single-writer editing session for one NaiNote replica.
//!
//! Capture the version before editing, then persist the Loro update and writer
//! state together. Only publish a successful save after that transaction commits.
//!
//! ```
//! use shared_core::{NoteDoc, PageKind};
//!
//! let mut note = NoteDoc::new()?;
//! let checkpoint = note.snapshot()?;
//! let mut tablet = NoteDoc::from_snapshot(&checkpoint)?;
//! let before = note.version();
//! let page = note.add_page(PageKind::default())?;
//! let update = note.updates_since(&before)?;
//! tablet.merge(&update)?;
//! assert_eq!(tablet.view()?.pages[0].unit_id, page);
//! # Ok::<(), shared_core::Error>(())
//! ```

mod document;
mod history;
mod ink;
mod model;
mod schema;
mod workspace;

pub use workspace::{WorkspaceDoc, WorkspaceEntry};

pub use document::{NoteDoc, WriterState};
pub use ink::{Eraser, InkUpdate};
pub use loro::VersionVector;
pub use model::{
    Canvas, InkPoint, InkRange, NoteView, Page, PageKind, PdfSource, Pen, Points, Rotation, Stroke,
};
pub use schema::parse_id;
pub use uuid::Uuid;

pub type Result<T> = std::result::Result<T, Error>;

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("invalid {0}")]
    Invalid(&'static str),
    #[error("unsupported note schema version {0}")]
    UnsupportedSchema(i64),
    #[error("unsupported note feature: {0}")]
    UnsupportedFeature(&'static str),
    #[error("missing dependencies, request updates again from the saved version")]
    MissingDependencies,
    #[error("update belongs to another note")]
    WrongDocument,
    #[error("update removes or replaces an existing {0}")]
    Immutable(&'static str),
    #[error("page {0} not found")]
    PageNotFound(Uuid),
    #[error("page {0} is hidden")]
    HiddenPage(Uuid),
    #[error("stroke {0} not found")]
    StrokeNotFound(Uuid),
    #[error(transparent)]
    Loro(#[from] loro::LoroError),
    #[error(transparent)]
    Encode(#[from] loro::LoroEncodeError),
}
