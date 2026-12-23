use std::io;
use std::path::PathBuf;

use rohditor_image::ImageError;
use thiserror::Error;

use crate::MAX_LONG_EDGE;

/// Why a smart preview could not be built, read or written.
#[derive(Debug, Error)]
pub enum SmartPreviewError {
    #[error("not a smart preview file")]
    WrongMagic,

    #[error("unsupported smart preview format version {found}")]
    UnsupportedVersion { found: u32 },

    #[error("smart preview is {width}x{height}; the long edge may be at most {MAX_LONG_EDGE} px")]
    TooLarge { width: usize, height: usize },

    #[error("smart preview file is larger than the maximum of {maximum} bytes")]
    FileTooLarge { maximum: u64 },

    #[error("smart preview file is truncated")]
    Truncated,

    /// The file has the right shape but its content is damaged or inconsistent.
    #[error("damaged smart preview file: {reason}")]
    Damaged { reason: String },

    /// The image or metadata cannot be a smart preview.
    #[error("invalid smart preview: {reason}")]
    Invalid { reason: &'static str },

    #[error("could not compress the smart preview: {reason}")]
    Encode { reason: String },

    #[error(transparent)]
    Image(#[from] ImageError),

    #[error("could not {operation} {path}: {source}")]
    Io {
        operation: &'static str,
        path: PathBuf,
        source: io::Error,
    },
}
