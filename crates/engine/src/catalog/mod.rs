//! The photo library behind a frontend: what it shows, the folder tree, the
//! selection, and the background worker that scans and fills thumbnails.
//!
//! The worker mirrors the render coordinator: the UI thread sends requests and
//! drains events while a dedicated thread scans folders and fills thumbnails.
//! The document/render pipeline stays untouched, and the catalog thread pauses
//! while the document worker is busy so editing work is never starved.
//!
//! A photo with a saved edit gets a thumbnail that shows it, rendered on the CPU and cached per
//! edit; the others show the camera's embedded preview.

use std::collections::HashMap;
use std::path::PathBuf;

use rohditor_catalog::{FolderListing, PlaceholderReason, ScannedFile, Thumbnail, UnsupportedRaw};
use rohditor_raw::SourceIdentity;
use rohditor_sidecar::PhotoId;

use rohditor_sidecar::marks::PhotoMarks;

mod coordinator;
pub mod describing;
mod edited;
#[cfg(test)]
mod edited_tests;
pub mod folder_tree;
pub mod grid;
mod interrupt;
pub mod library;
pub mod marking;
mod queue;
mod selection;
mod source;
mod state;
#[cfg(test)]
mod test_directory;
mod worker;

pub use coordinator::CatalogCoordinator;
pub use selection::PhotoSelection;
pub use source::CatalogSource;
pub use state::{CatalogState, ThumbnailSlot};

/// What the worker reports. `generation` numbers the scans, so that results of
/// an earlier one are told apart even when it was of the same source.
#[derive(Debug)]
pub enum CatalogEvent {
    ScanStarted {
        generation: u64,
        source: CatalogSource,
    },
    ScanEntries {
        generation: u64,
        files: Vec<ScannedFile>,
        /// The rating and color label of each marked photo or virtual copy, from its sidecar.
        marks: HashMap<PhotoId, PhotoMarks>,
    },
    /// Precedes [`Self::ScanEntries`] of a folder: the RAW files it holds that were left out
    /// because their format is not supported yet.
    ScanUnsupported {
        generation: u64,
        formats: Vec<UnsupportedRaw>,
    },
    ScanFailed {
        generation: u64,
        reason: String,
    },
    ThumbnailReady {
        generation: u64,
        id: PhotoId,
        identity: SourceIdentity,
        outcome: ThumbnailResult,
        captured_at: Option<String>,
    },
    /// For the [`folder_tree::FolderTree`]; unrelated to the scanned source.
    FolderListed {
        folder: PathBuf,
        result: Result<FolderListing, String>,
    },
    WorkerStopped {
        message: String,
    },
}

/// Outcome of one thumbnail attempt, ready for a UI slot.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ThumbnailResult {
    Ready(Thumbnail),
    Placeholder(PlaceholderReason),
    Failed(String),
}
