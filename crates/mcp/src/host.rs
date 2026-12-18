//! The **Photo host**: what the MCP tools need from wherever the photos live.
//!
//! The tools are written once against [`PhotoHost`]. The headless host
//! ([`crate::HeadlessHost`]) reads photos and **Sidecars** on disk; a later host
//! inside the desktop app will serve the photos open there.

use std::path::{Path, PathBuf};

use rohditor_catalog::marks::PhotoMarks;
use rohditor_core::CancellationToken;
use rohditor_edit::EditRecipe;
use rohditor_image::DisplayRgbImage;
use rohditor_raw::RawFileInfo;
use thiserror::Error;

/// Photos and serves their metadata, **Recipes** and renders to the tools.
///
/// Every method blocks (decoding and rendering take a while), so the server
/// calls them off its async threads.
pub trait PhotoHost: Send + Sync {
    /// The photos and subfolders of `folder`, or of the host's first folder when `None`.
    fn list_photos(&self, folder: Option<&Path>) -> Result<PhotoListing, HostError>;

    /// One photo's capture metadata, **Rating**, **Color label** and saved recipe.
    fn photo(&self, photo: &Path) -> Result<PhotoRecord, HostError>;

    /// The photo rendered as sRGB, at most `max_long_edge` pixels on its long edge. Stops with
    /// [`HostError::Cancelled`] once `cancel` is cancelled, at least before the RAW is decoded.
    fn render(
        &self,
        photo: &Path,
        variant: PreviewVariant,
        max_long_edge: usize,
        cancel: &CancellationToken,
    ) -> Result<DisplayRgbImage<u8>, HostError>;
}

/// The contents of one folder.
#[derive(Debug, Clone, PartialEq)]
pub struct PhotoListing {
    pub folder: PathBuf,
    pub folders: Vec<PathBuf>,
    pub photos: Vec<PhotoEntry>,
}

/// One photo of a listing.
#[derive(Debug, Clone, PartialEq)]
pub struct PhotoEntry {
    pub path: PathBuf,
    pub marks: PhotoMarks,
    /// Whether the photo has a saved recipe.
    pub edited: bool,
}

/// What a host knows about one photo without rendering it.
#[derive(Debug, Clone)]
pub struct PhotoRecord {
    pub path: PathBuf,
    pub info: RawFileInfo,
    pub marks: PhotoMarks,
    /// The saved recipe; `None` for a photo that was never edited.
    pub recipe: Option<EditRecipe>,
}

/// Which version of a photo to render.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PreviewVariant {
    /// With the saved recipe, or the default recipe when there is none.
    Edited,
    /// With the default recipe a newly opened photo starts from.
    Unedited,
    /// The camera's embedded JPEG.
    Camera,
}

/// Why a host could not answer.
#[derive(Debug, Error)]
pub enum HostError {
    #[error("{path} is outside the folders this server may read ({roots})")]
    OutsideRoots { path: PathBuf, roots: String },

    #[error("{path} does not exist")]
    NotFound { path: PathBuf },

    #[error("{path} is a folder, not a photo")]
    NotAPhoto { path: PathBuf },

    #[error("{path} has no embedded camera JPEG")]
    NoCameraPreview { path: PathBuf },

    #[error("the request was cancelled")]
    Cancelled,

    #[error("{context} {path}: {reason}")]
    Failed {
        context: &'static str,
        path: PathBuf,
        reason: String,
    },
}

impl HostError {
    /// A failure of one step on one photo.
    pub(crate) fn failed(
        context: &'static str,
        path: &Path,
        reason: impl std::fmt::Display,
    ) -> Self {
        Self::Failed {
            context,
            path: path.to_owned(),
            reason: reason.to_string(),
        }
    }
}
