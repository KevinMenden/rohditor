//! Typed display conversion and output-policy dispatch.

pub use super::metadata::{clip_linear_srgb_for_output, convert_rec2020_to_display_srgb};

/// Explicit output clipping/gamut policy. Both map into the gamut of the
/// output color space: sRGB for previews, and Display P3 for an export in
/// `ExportColorSpace::DisplayP3`. The names predate the P3 option.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum OutputPolicy {
    /// Hard-clip each channel to the output gamut.
    #[default]
    ClipToSrgb,
    /// Chroma Compress (OKLCH, hue and lightness kept) into the output gamut.
    ChromaCompressToSrgb,
}

impl OutputPolicy {
    #[must_use]
    pub const fn display_name(self) -> &'static str {
        match self {
            Self::ClipToSrgb => "Clip to sRGB",
            Self::ChromaCompressToSrgb => "Chroma compress to sRGB",
        }
    }

    #[must_use]
    pub const fn algorithm_version(self) -> Option<u16> {
        match self {
            Self::ClipToSrgb => None,
            Self::ChromaCompressToSrgb => Some(rohditor_color::CHROMA_COMPRESS_ALGORITHM_VERSION),
        }
    }
}
