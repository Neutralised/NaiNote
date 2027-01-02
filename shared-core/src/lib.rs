//! Shared Rust core for NaiNote replicas, editing sessions, ink geometry,
//! and media structure inspection.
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

#![forbid(unsafe_code)]

pub mod appearance;
mod document;
pub mod drawing;
mod history;
mod ink;
pub mod layout;
pub mod markdown;
pub mod media;
mod model;
pub mod protocol;
pub mod replica;
mod schema;
pub mod transfer;
pub mod workspace;
mod workspace_doc;

pub use document::{NoteDoc, WriterState};
pub use ink::{
    EraseFilter, Eraser, InkUpdate, LassoSelection, SelectedStroke, TranslateResult,
    TranslatedStroke,
};
pub use loro::VersionVector;
pub use media::{
    VerifiedAssetMeta, inspect_asset, inspect_asset_shared, inspect_image, inspect_pdf,
    inspect_pdf_data,
};
pub use model::{
    Canvas, InkPoint, InkRange, NoteView, Page, PageKind, PdfSource, Pen, Points, Rotation, Stroke,
};
pub use protocol::{
    AssetHash, ContentDigest, DEFAULT_PART_SIZE, MAX_IMAGE_BYTES, MAX_PDF_BYTES, MediaType,
    UploadLayout, WireVersion, version_eq, version_leq,
};
pub use replica::{AssetUsage, HiddenRef, NoteAssets, NoteReplica, VALIDATOR_VERSION};
pub use schema::{
    Bookmark, BookmarkTarget, ExportFormat, ExportUnit, ExportView, Paper, Pattern,
    is_external_link, parse_id, require_v7,
};
pub use uuid::Uuid;
pub use workspace::{
    PurgeMember, PurgePlan, WorkspaceEntry as WorkspaceTreeEntry, WorkspaceEntryKind,
    WorkspaceReplica, WorkspaceView, WorkspaceWriter, fresh_unused_peer_id,
};
pub use workspace_doc::WorkspaceDoc;

pub type Result<T> = std::result::Result<T, Error>;

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("invalid {0}")]
    Invalid(&'static str),
    #[error("unsupported schema version {0}")]
    UnsupportedSchema(i64),
    #[error("unsupported note feature: {0}")]
    UnsupportedFeature(&'static str),
    #[error("missing dependencies, request updates again from the saved version")]
    MissingDependencies,
    #[error("update belongs to another note")]
    WrongDocument,
    #[error("update removes or replaces an existing {0}")]
    Immutable(&'static str),
    #[error("client is not permitted to modify {0}")]
    PermissionDenied(&'static str),
    #[error("file size {size} exceeds limit {limit}")]
    FileTooLarge { size: u64, limit: u64 },
    #[error("target version or scope changed")]
    VersionChanged,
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
