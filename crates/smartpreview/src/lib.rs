//! Smart previews: small camera-native copies of photos, and the `.rohsmart` file that holds one.
//!
//! The phone app never opens a RAW. It edits a [`SmartPreview`] that the desktop wrote beside it:
//! the photo after highlight handling, demosaic, optics and area reduction, still in
//! camera-native RGB before white balance, with the camera color data needed to render it. This
//! crate holds the type and the file format; developing and rendering one is the pipeline's job.
//!
//! # File format, version 2
//!
//! All integers are little-endian.
//!
//! | Bytes | Content |
//! | --- | --- |
//! | 8 | Magic, `ROHSMART` |
//! | 4 | Format version (`u32`) |
//! | 4 | Length of the metadata (`u32`), at most 1 MiB |
//! | 8 | Length of the pixel data (`u64`) |
//! | 4 | CRC-32 of the pixel data (`u32`) |
//! | ... | Metadata: UTF-8 JSON with `width`, `height` and the fields of [`SmartPreviewMetadata`] |
//! | ... | Pixel data: one JPEG XL codestream, to the end of the file |
//!
//! The metadata is not compressed and comes first, so a reader can tell from the start of the file
//! whether it is out of date.
//!
//! # Pixel encoding
//!
//! The pixels are compressed with loss, as JPEG XL with 32-bit float samples. That makes a file
//! about 2 MB; without loss it is about 14 MB, and a free cloud account would hold only a few
//! hundred. JPEG XL hides its errors from the eye in a finished picture, but these pixels are
//! edited first, so they are prepared to look like one:
//!
//! - Each channel is multiplied by its as-shot white balance gain relative to green, so that gray
//!   is gray. JPEG XL stores color differences less precisely than brightness.
//! - All channels are multiplied by 16. JPEG XL works on roughly the cube root of a sample, but
//!   treats those far below one percent of white as nearly black. Four stops more keep the detail
//!   that lifted shadows show.
//!
//! Reading divides by the same factors. They follow from the metadata, so changing how they are
//! computed needs a new format version. The samples are not clipped: values above 1.0 from
//! highlight handling survive.
//!
//! Writing needs the `encode` feature (libjxl, C++). Reading is pure Rust.

#![cfg_attr(test, allow(clippy::unwrap_used))]

mod error;
mod file;
mod pixels;
mod preview;
#[cfg(all(test, feature = "encode"))]
mod test_support;

pub use error::SmartPreviewError;
pub use file::{
    FORMAT_VERSION, SMART_PREVIEW_SUFFIX, decode_smart_preview, read_smart_preview,
    read_smart_preview_metadata, smart_preview_path,
};
#[cfg(feature = "encode")]
pub use file::{encode_smart_preview, write_smart_preview, write_smart_preview_bytes};
pub use preview::{MAX_LONG_EDGE, SmartPreview, SmartPreviewMetadata};
