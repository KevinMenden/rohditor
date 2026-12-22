//! Smart previews: small camera-native copies of photos, and the `.rohsmart` file that holds one.
//!
//! The phone app never opens a RAW. It edits a [`SmartPreview`] that the desktop wrote beside it:
//! the photo after highlight handling, demosaic, optics and area reduction, still in
//! camera-native RGB before white balance, with the camera color data needed to render it. This
//! crate holds the type and the file format; developing and rendering one is the pipeline's job.
//!
//! # File format, version 1
//!
//! All integers are little-endian.
//!
//! | Bytes | Content |
//! | --- | --- |
//! | 8 | Magic, `ROHSMART` |
//! | 4 | Format version (`u32`) |
//! | 4 | Length of the metadata (`u32`), at most 1 MiB |
//! | 8 | Length of the pixel data (`u64`) |
//! | ... | Metadata: UTF-8 JSON with `width`, `height` and the fields of [`SmartPreviewMetadata`] |
//! | ... | Pixel data: one zlib stream, to the end of the file |
//!
//! The metadata is not compressed and comes first, so a reader can tell from the start of the file
//! whether it is out of date.
//!
//! # Pixel encoding
//!
//! Samples are stored as IEEE 754 half floats. Linear 16-bit integers have the same absolute step
//! everywhere, so the tenth stop below white gets only 64 of them, and lifted shadows band. A half float keeps 1024 steps in *every* stop down to 2^-14 (and even steps of 2^-24
//! below it), so its relative error is at most 0.05 % whatever exposure or white balance is
//! applied later. It also holds the values an integer would have to clip: the slightly negative
//! ones that resampling produces, and those above 1.0 from highlight handling and vignetting
//! correction.
//!
//! The half floats are then compressed without loss. Each is mapped to an integer in numeric
//! order, predicted from its left, upper and upper-left neighbors of the same channel (the median
//! edge detector of JPEG-LS), and replaced by the zigzag-coded difference. The low bytes of all
//! differences, then all high bytes, go through zlib, whose checksum also catches damaged pixels.
//!
//! Writing therefore rounds the `f32` samples once; reading a file and writing it again is
//! bit-exact.

#![cfg_attr(test, allow(clippy::unwrap_used))]

mod camera;
mod error;
mod file;
mod pixels;
mod preview;
#[cfg(test)]
mod test_support;

pub use camera::{CameraColor, ColorMatrix, ColorMatrixOrigin};
pub use error::SmartPreviewError;
pub use file::{
    FORMAT_VERSION, SMART_PREVIEW_SUFFIX, decode_smart_preview, encode_smart_preview,
    read_smart_preview, smart_preview_path, write_smart_preview,
};
pub use preview::{MAX_LONG_EDGE, SmartPreview, SmartPreviewMetadata};
