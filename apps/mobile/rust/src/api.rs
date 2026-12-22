//! Functions exposed to Dart.
//!
//! Those that are not `sync` run on a bridge worker thread, so Dart awaits them without blocking
//! the UI. Errors reach Dart as text to show.

use std::path::Path;

pub use crate::open_photo::OpenPhoto;
use crate::{library, thumbnail};

/// The Rohditor version the Rust library was built from.
#[flutter_rust_bridge::frb(sync)]
pub fn version() -> String {
    env!("CARGO_PKG_VERSION").to_owned()
}

/// A photo or virtual copy of a folder.
pub struct Photo {
    /// Where the RAW file is on the desktop's side: beside the smart preview and the sidecar.
    /// The phone does not have the file itself.
    pub raw_file: String,
    /// The number of a virtual copy, `None` for the photo itself.
    pub copy: Option<u32>,
    /// The file name to show, with the copy number.
    pub name: String,
    /// Zero to five stars.
    pub rating: u8,
    pub label: Option<PhotoLabel>,
    pub smart_preview: SmartPreviewStatus,
}

/// The color label of a photo.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PhotoLabel {
    Red,
    Yellow,
    Green,
    Blue,
    Purple,
}

/// Whether a photo can be shown.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SmartPreviewStatus {
    /// Developed with the settings of the photo's recipe.
    Current,
    /// Usable, but the recipe's settings from before the smart preview changed since.
    OutOfDate,
    /// The desktop has written none yet.
    Missing,
    /// Damaged, or written by a newer version.
    Unreadable,
}

/// A rendered photo, ready to draw.
pub struct RenderedPhoto {
    pub width: u32,
    pub height: u32,
    /// Tightly packed RGBA8 sRGB rows.
    pub rgba: Vec<u8>,
    /// Render time in microseconds.
    pub render_micros: u32,
}

/// The photos and virtual copies of `folder` that have a smart preview or a sidecar, by name.
pub fn list_photos(folder: String) -> Result<Vec<Photo>, String> {
    library::list(Path::new(&folder)).map_err(|error| format!("Could not read {folder}: {error}"))
}

/// The path of a JPEG of the edited photo, rendered into `cache_folder` unless it is there from
/// before. Its long edge is about `long_edge` pixels.
pub fn thumbnail(
    raw_file: String,
    copy: Option<u32>,
    long_edge: u32,
    cache_folder: String,
) -> Result<String, String> {
    let id = library::photo_id(raw_file, copy);
    thumbnail::cached(&id, long_edge, Path::new(&cache_folder))
        .map(|path| path.to_string_lossy().into_owned())
        .map_err(|error| error.to_string())
}

/// Load a photo or virtual copy into memory to render it. It holds up to 53 MB until Dart
/// disposes it, so open one at a time.
pub fn open_photo(raw_file: String, copy: Option<u32>) -> Result<OpenPhoto, String> {
    OpenPhoto::load(&library::photo_id(raw_file, copy)).map_err(|error| error.to_string())
}

impl OpenPhoto {
    /// Width of the upright, cropped photo at the largest size it can be rendered in.
    #[flutter_rust_bridge::frb(sync, getter)]
    pub fn width(&self) -> u32 {
        self.dimensions().0
    }

    /// Height of the upright, cropped photo at the largest size it can be rendered in.
    #[flutter_rust_bridge::frb(sync, getter)]
    pub fn height(&self) -> u32 {
        self.dimensions().1
    }

    /// Render the photo with its edits, about `long_edge` pixels long or as large as it gets.
    pub fn render(&self, long_edge: u32) -> Result<RenderedPhoto, String> {
        self.render_rgba(long_edge)
            .map_err(|error| error.to_string())
    }
}
