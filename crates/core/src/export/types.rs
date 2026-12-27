use std::path::Path;

use rohditor_image::{DisplayColorSpace, DisplayRgbImage};
use rohditor_neural::UpscaleFactor;
use serde::{Deserialize, Serialize};

use super::{ExportError, OutputSharpening, PluginFormat};
use crate::DitherMode;

pub const JPEG_QUALITY_MIN: u8 = 1;
pub const JPEG_QUALITY_MAX: u8 = 100;
pub const JPEG_QUALITY_DEFAULT: u8 = 90;

/// Headroom range of a gain-map JPEG, in whole stops above diffuse white. Four stops (16x)
/// is about the most current Apple XDR displays offer; more only costs gain-map precision.
pub const HDR_HEADROOM_STOPS_MIN: u8 = 1;
pub const HDR_HEADROOM_STOPS_MAX: u8 = 4;

/// Encoded file format and format-specific settings.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum ExportFormat {
    Jpeg {
        quality: u8,
    },
    Png {
        bit_depth: PngBitDepth,
    },
    Tiff {
        bit_depth: OutputBitDepth,
        compression: TiffCompression,
    },
    /// An 8-bit SDR JPEG base with an appended gain-map JPEG that lifts highlights up to
    /// `headroom_stops` above diffuse white on an HDR display. It carries both ISO 21496-1
    /// and Ultra HDR metadata (see `export_gain_map_image`).
    GainMapJpeg {
        quality: u8,
        headroom_stops: u8,
    },
    /// A format that an installed plugin encodes.
    Plugin(PluginFormat),
}

impl ExportFormat {
    #[must_use]
    pub const fn bit_depth(&self) -> OutputBitDepth {
        match self {
            Self::Jpeg { .. }
            | Self::GainMapJpeg { .. }
            | Self::Png {
                bit_depth: PngBitDepth::Eight,
            } => OutputBitDepth::Eight,
            Self::Png {
                bit_depth: PngBitDepth::Sixteen,
            } => OutputBitDepth::Sixteen,
            Self::Tiff { bit_depth, .. } => *bit_depth,
            Self::Plugin(format) => format.bit_depth,
        }
    }

    #[must_use]
    pub fn description(&self) -> &str {
        match self {
            Self::Jpeg { .. } => "JPEG",
            Self::GainMapJpeg { .. } => "HDR gain-map JPEG",
            Self::Png { .. } => "PNG",
            Self::Tiff { .. } => "TIFF",
            Self::Plugin(format) => &format.label,
        }
    }

    /// The extension generated file names get.
    #[must_use]
    pub fn file_extension(&self) -> &str {
        match self {
            Self::Jpeg { .. } | Self::GainMapJpeg { .. } => "jpg",
            Self::Png { .. } => "png",
            Self::Tiff { .. } => "tif",
            Self::Plugin(format) => format.extensions.first().map_or("", String::as_str),
        }
    }

    #[must_use]
    pub fn accepts_extension(&self, extension: &str) -> bool {
        match self {
            Self::Jpeg { .. } | Self::GainMapJpeg { .. } => {
                extension.eq_ignore_ascii_case("jpg") || extension.eq_ignore_ascii_case("jpeg")
            }
            Self::Png { .. } => extension.eq_ignore_ascii_case("png"),
            Self::Tiff { .. } => {
                extension.eq_ignore_ascii_case("tif") || extension.eq_ignore_ascii_case("tiff")
            }
            Self::Plugin(format) => format
                .extensions
                .iter()
                .any(|accepted| extension.eq_ignore_ascii_case(accepted)),
        }
    }
}

/// Supported PNG sample depths.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PngBitDepth {
    #[default]
    Eight,
    Sixteen,
}

/// Lossless compression of TIFF strips. Compressed output uses the horizontal
/// predictor, which helps smooth photographic data considerably.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TiffCompression {
    None,
    Lzw,
    #[default]
    Deflate,
}

/// Integer sample depth required by an export format.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum OutputBitDepth {
    #[default]
    Eight,
    Sixteen,
}

impl OutputBitDepth {
    #[must_use]
    pub const fn bits(self) -> u8 {
        match self {
            Self::Eight => 8,
            Self::Sixteen => 16,
        }
    }

    #[must_use]
    pub(crate) const fn bytes_per_sample(self) -> usize {
        match self {
            Self::Eight => 1,
            Self::Sixteen => 2,
        }
    }
}

/// Display color space an export is encoded in and tagged with. Previews are
/// always sRGB; this only changes the exported file.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ExportColorSpace {
    #[default]
    Srgb,
    DisplayP3,
}

impl ExportColorSpace {
    /// The output-ready image color space, which also selects the embedded ICC profile.
    #[must_use]
    pub const fn display(self) -> DisplayColorSpace {
        match self {
            Self::Srgb => DisplayColorSpace::SRGB,
            Self::DisplayP3 => DisplayColorSpace::DISPLAY_P3,
        }
    }

    #[must_use]
    pub const fn description(self) -> &'static str {
        self.display().description()
    }
}

/// Capture metadata of the source included in the exported file.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ExportMetadataPolicy {
    None,
    #[default]
    Safe,
}

/// Pixel size of the exported image relative to the cropped, oriented result.
///
/// Resizing never upscales: a target at least as large as the image on the
/// limiting axis keeps the original size.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum OutputSize {
    #[default]
    Original,
    /// Scale so the longer edge has this many pixels.
    LongEdge { pixels: u32 },
    /// Scale to fit inside this bounding box, keeping the aspect ratio.
    Fit { width: u32, height: u32 },
}

impl OutputSize {
    pub fn validate(self) -> Result<(), ExportError> {
        let valid = match self {
            Self::Original => true,
            Self::LongEdge { pixels } => pixels > 0,
            Self::Fit { width, height } => width > 0 && height > 0,
        };
        if valid {
            Ok(())
        } else {
            Err(ExportError::InvalidSettings {
                reason: "export size must be at least 1 pixel on each axis".to_owned(),
            })
        }
    }

    /// Final pixel size for a cropped, oriented `width` x `height` image.
    ///
    /// The limiting axis lands exactly on its target; the other axis is the
    /// aspect-preserving value rounded to the nearest pixel (at least 1).
    #[must_use]
    pub fn resolve(self, width: usize, height: usize) -> (usize, usize) {
        let (box_width, box_height) = match self {
            Self::Original => return (width, height),
            Self::LongEdge { pixels } => (pixels as usize, pixels as usize),
            Self::Fit { width, height } => (width as usize, height as usize),
        };
        // Compare box_width/width with box_height/height by cross-multiplying.
        let (box_width, box_height) = (box_width as u128, box_height as u128);
        let (src_width, src_height) = (width as u128, height as u128);
        let width_limited = box_width * src_height <= box_height * src_width;
        let (target, limiting, other) = if width_limited {
            (box_width, src_width, src_height)
        } else {
            (box_height, src_height, src_width)
        };
        if target >= limiting {
            return (width, height);
        }
        // round(other * target / limiting) in integers.
        let scaled = ((2 * other * target + limiting) / (2 * limiting)).max(1) as usize;
        let target = target as usize;
        if width_limited {
            (target, scaled)
        } else {
            (scaled, target)
        }
    }
}

/// What to do when an export's destination name is already taken.
///
/// Name planning ([`super::BatchPlanner`]) applies the policy before anything is
/// written. [`export_image`](super::export_image) itself only distinguishes
/// replacing from not replacing, so a file that appears after planning is
/// never replaced unless the policy is `Overwrite`.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CollisionPolicy {
    /// Leave the existing file alone and do not export this photo.
    #[default]
    Skip,
    /// Replace an existing file. Names that collide within one batch are still
    /// renamed, so a batch never overwrites its own earlier output.
    Overwrite,
    /// Export under the next free name (`name-1`, `name-2`, ...).
    AutoRename,
}

impl CollisionPolicy {
    /// The two-way choice of the CLI's `--force` flag and the dialog toggle.
    #[must_use]
    pub const fn overwrite_if(overwrite: bool) -> Self {
        if overwrite {
            Self::Overwrite
        } else {
            Self::Skip
        }
    }

    /// Whether writing may replace a file that is already there.
    #[must_use]
    pub const fn replaces_existing(self) -> bool {
        matches!(self, Self::Overwrite)
    }
}

/// Stable export choices, independent of any CLI or UI widgets.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ExportSettings {
    pub format: ExportFormat,
    pub dithering: DitherMode,
    pub metadata: ExportMetadataPolicy,
    /// Write the photo's title, caption, keywords, creator and copyright
    /// ([`DescriptiveMetadata`](super::DescriptiveMetadata)) into the file.
    #[serde(default = "default_true")]
    pub descriptive_metadata: bool,
    pub collision: CollisionPolicy,
    pub size: OutputSize,
    /// Applied after resize, on export only. `None` leaves pixels untouched.
    pub sharpening: Option<OutputSharpening>,
    /// Encoding and embedded ICC profile of the exported file; previews stay
    /// sRGB. Settings saved before this option read as sRGB.
    #[serde(default)]
    pub color_space: ExportColorSpace,
    /// Optional post-render AI upscaling (2x or 4x) on export only.
    #[serde(default)]
    pub upscale: Option<UpscaleFactor>,
}

const fn default_true() -> bool {
    true
}

impl Default for ExportSettings {
    fn default() -> Self {
        Self {
            format: ExportFormat::Png {
                bit_depth: PngBitDepth::Eight,
            },
            dithering: DitherMode::None,
            metadata: ExportMetadataPolicy::Safe,
            descriptive_metadata: true,
            collision: CollisionPolicy::Skip,
            size: OutputSize::Original,
            sharpening: None,
            color_space: ExportColorSpace::Srgb,
            upscale: None,
        }
    }
}

impl ExportSettings {
    pub fn validate(&self) -> Result<(), ExportError> {
        self.size.validate()?;
        match &self.format {
            ExportFormat::Jpeg { quality } => validate_jpeg_quality(*quality),
            ExportFormat::GainMapJpeg {
                quality,
                headroom_stops,
            } => {
                validate_jpeg_quality(*quality)?;
                self.validate_gain_map(*headroom_stops)
            }
            // Whether the plugin still takes these choices is `PluginSet::check_format`.
            ExportFormat::Png { .. } | ExportFormat::Tiff { .. } | ExportFormat::Plugin(_) => {
                Ok(())
            }
        }
    }

    /// Gain-map limits of v1: the HDR rendition has neither output sharpening nor AI
    /// upscaling, so a base with either would no longer match the map computed against it.
    fn validate_gain_map(&self, headroom_stops: u8) -> Result<(), ExportError> {
        let reason = if !(HDR_HEADROOM_STOPS_MIN..=HDR_HEADROOM_STOPS_MAX).contains(&headroom_stops)
        {
            format!(
                "HDR headroom {headroom_stops} stops is outside the inclusive range {HDR_HEADROOM_STOPS_MIN}..={HDR_HEADROOM_STOPS_MAX}"
            )
        } else if self.sharpening.is_some() {
            "output sharpening is not supported for gain-map JPEG export yet".to_owned()
        } else if self.upscale.is_some() {
            "AI upscaling is not supported for gain-map JPEG export yet".to_owned()
        } else {
            return Ok(());
        };
        Err(ExportError::InvalidSettings { reason })
    }

    pub fn validate_destination(&self, destination: &Path) -> Result<(), ExportError> {
        self.validate()?;
        let extension = destination
            .extension()
            .and_then(|value| value.to_str())
            .unwrap_or_default();
        if self.format.accepts_extension(extension) {
            return Ok(());
        }
        Err(ExportError::InvalidSettings {
            reason: format!(
                "{} export destination {} has an incompatible extension",
                self.format.description(),
                destination.display()
            ),
        })
    }
}

fn validate_jpeg_quality(quality: u8) -> Result<(), ExportError> {
    if (JPEG_QUALITY_MIN..=JPEG_QUALITY_MAX).contains(&quality) {
        return Ok(());
    }
    Err(ExportError::InvalidSettings {
        reason: format!(
            "JPEG quality {quality} is outside the inclusive range {JPEG_QUALITY_MIN}..={JPEG_QUALITY_MAX}"
        ),
    })
}

/// Quantized, transfer-encoded pixels ready for a file encoder. The color
/// space travels with the pixels and selects the embedded ICC profile.
#[derive(Debug)]
pub enum ExportImage {
    Rgb8(DisplayRgbImage<u8>),
    Rgb16(DisplayRgbImage<u16>),
}

impl ExportImage {
    #[must_use]
    pub const fn width(&self) -> usize {
        match self {
            Self::Rgb8(image) => image.width(),
            Self::Rgb16(image) => image.width(),
        }
    }

    #[must_use]
    pub const fn height(&self) -> usize {
        match self {
            Self::Rgb8(image) => image.height(),
            Self::Rgb16(image) => image.height(),
        }
    }

    #[must_use]
    pub const fn row_stride(&self) -> usize {
        match self {
            Self::Rgb8(image) => image.row_stride(),
            Self::Rgb16(image) => image.row_stride(),
        }
    }

    /// Bytes of the samples.
    #[must_use]
    pub fn buffer_bytes(&self) -> usize {
        match self {
            Self::Rgb8(image) => size_of_val(image.data()),
            Self::Rgb16(image) => size_of_val(image.data()),
        }
    }

    #[must_use]
    pub const fn bit_depth(&self) -> OutputBitDepth {
        match self {
            Self::Rgb8(_) => OutputBitDepth::Eight,
            Self::Rgb16(_) => OutputBitDepth::Sixteen,
        }
    }

    #[must_use]
    pub const fn color_space(&self) -> DisplayColorSpace {
        match self {
            Self::Rgb8(image) => image.color_space(),
            Self::Rgb16(image) => image.color_space(),
        }
    }
}

/// Facts about a successfully committed export.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ExportReport {
    pub width: usize,
    pub height: usize,
    pub bit_depth: OutputBitDepth,
    pub bytes_written: u64,
    pub metadata_embedded: bool,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn long_edge_resolves_both_orientations_and_rounds_to_nearest() {
        let long = OutputSize::LongEdge { pixels: 1000 };
        assert_eq!(long.resolve(6000, 4000), (1000, 667));
        assert_eq!(long.resolve(4000, 6000), (667, 1000));
        // 3 * 5 / 7 = 2.14
        assert_eq!(OutputSize::LongEdge { pixels: 5 }.resolve(7, 3), (5, 2));
        // The short edge never collapses below one pixel.
        assert_eq!(OutputSize::LongEdge { pixels: 2 }.resolve(1000, 3), (2, 1));
    }

    #[test]
    fn resize_never_upscales() {
        let long = OutputSize::LongEdge { pixels: 8000 };
        assert_eq!(long.resolve(6000, 4000), (6000, 4000));
        let fit = OutputSize::Fit {
            width: 7000,
            height: 100,
        };
        assert_eq!(fit.resolve(6000, 4000), (150, 100));
        let wide = OutputSize::Fit {
            width: 7000,
            height: 5000,
        };
        assert_eq!(wide.resolve(6000, 4000), (6000, 4000));
    }

    #[test]
    fn fit_uses_the_tighter_box_side() {
        let fit = OutputSize::Fit {
            width: 1200,
            height: 1200,
        };
        assert_eq!(fit.resolve(3000, 2000), (1200, 800));
        assert_eq!(fit.resolve(2000, 3000), (800, 1200));
        let tall_box = OutputSize::Fit {
            width: 500,
            height: 2000,
        };
        assert_eq!(tall_box.resolve(3000, 2000), (500, 333));
    }

    #[test]
    fn zero_sizes_are_rejected() {
        assert!(OutputSize::LongEdge { pixels: 0 }.validate().is_err());
        assert!(
            OutputSize::Fit {
                width: 10,
                height: 0
            }
            .validate()
            .is_err()
        );
        assert!(OutputSize::Original.validate().is_ok());
    }
}
