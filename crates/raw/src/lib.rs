//! Camera-RAW decoding behind Rohditor-owned types.
//!
//! No `rawler` type is part of this crate's public API. That boundary is
//! intentional because `rawler` does not currently promise a stable API.

mod decoder;
mod details;
mod display;
mod dng_encoding;
mod dng_levels;
mod dng_writer;
mod layout;
mod lens_correction;
mod model;
mod panasonic;
mod rawler_adapter;
mod white_level;

pub use decoder::{
    DecoderLimits, RawDecoder, RawError, RawSession, SUPPORTED_EXTENSIONS,
    UNSUPPORTED_RAW_EXTENSIONS,
};
pub use details::InfoRow;
pub use dng_writer::{DngWriteError, write_dng};
pub use lens_correction::{
    ChromaticCurves, EmbeddedCorrectionSource, EmbeddedLensCorrection, RadialCurve, RadialFrame,
};
pub use model::{
    CaptureMetadata, CfaPattern, EmbeddedPreviewInfo, EncodedPreview, EncodedPreviewFormat,
    ImageRect, LevelPattern, PhotometricInterpretation, RationalValue, RawFileInfo, RawFrame,
    SourceIdentity,
};
pub use rawler_adapter::RawlerDecoder;
