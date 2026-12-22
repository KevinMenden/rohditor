//! UI-independent photo catalog primitives.
//!
//! The catalog deliberately works from embedded RAW previews. It never needs
//! to decode a sensor buffer just to make an image browseable.

mod cache;
pub mod index;
pub mod marks;
mod photo_id;
pub mod photo_metadata;
mod scanner;
mod thumbnail;
pub mod xmp;

pub use cache::{CacheError, CachedThumbnail, EditFingerprint, ThumbnailCache, ThumbnailCacheKey};
pub use photo_id::{
    COPY_MARKER, MIN_COPY_NUMBER, PhotoId, SIDECAR_SUFFIX, list_copy_numbers, next_copy_number,
    parse_copy_sidecar_name,
};
pub use scanner::{
    CatalogEntry, FolderListing, ScanError, ScannedFile, UnsupportedRaw, list_folder, scan_files,
    scan_folder, scan_photo_ids, scan_unsupported_raw,
};
pub use thumbnail::{
    DEFAULT_THUMBNAIL_JPEG_QUALITY, DEFAULT_THUMBNAIL_LONG_EDGE, GeneratedThumbnail,
    PlaceholderReason, Thumbnail, ThumbnailError, ThumbnailGenerator, ThumbnailOptions,
    ThumbnailOptionsError, ThumbnailOutcome,
};
