//! What a user chooses in an export dialog, and how it maps to the core
//! [`ExportSettings`]. Toolkit-free, so every frontend offers the same choices
//! and defaults.

use std::path::Path;

use rohditor_core::{
    CollisionPolicy, DitherMode, ExportColorSpace, ExportError, ExportFormat, ExportMetadataPolicy,
    ExportSettings, FileNameTemplate, OutputBitDepth, OutputSharpening, OutputSize, PhotoNameInfo,
    PluginFormat, PluginSet, PngBitDepth, TiffCompression, UpscaleFactor,
};
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ExportKind {
    #[default]
    Jpeg,
    Png,
    Tiff,
    /// An HDR gain-map JPEG; it has no output sharpening or AI upscaling.
    GainMapJpeg,
    /// A format of an installed plugin, with the choices made for it.
    Plugin(PluginFormat),
}

impl ExportKind {
    /// Whether the format is a JPEG with a quality setting.
    pub const fn has_jpeg_quality(&self) -> bool {
        matches!(self, Self::Jpeg | Self::GainMapJpeg)
    }
}

/// The headroom a new dialog starts with, in stops above diffuse white.
pub const DEFAULT_HDR_HEADROOM_STOPS: u8 = 2;

/// Integer sample depth of the formats that offer a choice (PNG and TIFF).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BitDepth {
    #[default]
    Eight,
    Sixteen,
}

/// Which size control the dialog shows.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SizeMode {
    #[default]
    Original,
    LongEdge,
    Fit,
}

/// The export dialog's editable state. It is stored as the user's last choices and in export
/// presets ([`crate::export_choices`]); a field a stored file lacks takes the default.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct ExportOptions {
    pub kind: ExportKind,
    /// Quality of a JPEG, and of both JPEGs of a gain-map JPEG.
    pub jpeg_quality: u8,
    /// Stops above diffuse white that a gain-map JPEG's highlights reach on an HDR display.
    pub hdr_headroom_stops: u8,
    pub bit_depth: BitDepth,
    pub tiff_compression: TiffCompression,
    pub size_mode: SizeMode,
    pub long_edge: u32,
    pub fit_width: u32,
    pub fit_height: u32,
    /// Post-render AI upscaling; export-only (`None` is off).
    pub upscale: Option<UpscaleFactor>,
    /// Export-only; `None` is off.
    pub sharpening: Option<OutputSharpening>,
    /// Color space of the exported file (sRGB or Display P3).
    pub color_space: ExportColorSpace,
    pub dither: bool,
    /// Capture fields: camera, lens, exposure and date.
    pub safe_metadata: bool,
    /// The photo's title, caption, keywords, creator and copyright.
    pub descriptive_metadata: bool,
}

/// The JPEG quality a new export dialog starts with.
pub const DEFAULT_JPEG_QUALITY: u8 = 92;

/// What a new export dialog starts with: a full-size sRGB JPEG at [`DEFAULT_JPEG_QUALITY`].
impl Default for ExportOptions {
    fn default() -> Self {
        Self::with_jpeg_quality(DEFAULT_JPEG_QUALITY)
    }
}

impl ExportOptions {
    pub const fn with_jpeg_quality(jpeg_quality: u8) -> Self {
        Self {
            kind: ExportKind::Jpeg,
            jpeg_quality,
            hdr_headroom_stops: DEFAULT_HDR_HEADROOM_STOPS,
            bit_depth: BitDepth::Eight,
            tiff_compression: TiffCompression::Deflate,
            size_mode: SizeMode::Original,
            long_edge: 2048,
            fit_width: 2048,
            fit_height: 2048,
            upscale: None,
            sharpening: None,
            color_space: ExportColorSpace::Srgb,
            dither: false,
            safe_metadata: true,
            descriptive_metadata: true,
        }
    }

    /// The core settings an export job runs with.
    pub fn core(&self) -> ExportSettings {
        // A gain-map JPEG cannot be sharpened or upscaled; the choices are kept for when the
        // user goes back to another format.
        let hdr = self.kind == ExportKind::GainMapJpeg;
        ExportSettings {
            format: match &self.kind {
                ExportKind::Jpeg => ExportFormat::Jpeg {
                    quality: self.jpeg_quality,
                },
                ExportKind::GainMapJpeg => ExportFormat::GainMapJpeg {
                    quality: self.jpeg_quality,
                    headroom_stops: self.hdr_headroom_stops,
                },
                ExportKind::Png => ExportFormat::Png {
                    bit_depth: match self.bit_depth {
                        BitDepth::Eight => PngBitDepth::Eight,
                        BitDepth::Sixteen => PngBitDepth::Sixteen,
                    },
                },
                ExportKind::Tiff => ExportFormat::Tiff {
                    bit_depth: match self.bit_depth {
                        BitDepth::Eight => OutputBitDepth::Eight,
                        BitDepth::Sixteen => OutputBitDepth::Sixteen,
                    },
                    compression: self.tiff_compression,
                },
                ExportKind::Plugin(format) => ExportFormat::Plugin(format.clone()),
            },
            dithering: if self.dither {
                DitherMode::Ordered8x8
            } else {
                DitherMode::None
            },
            metadata: if self.safe_metadata {
                ExportMetadataPolicy::Safe
            } else {
                ExportMetadataPolicy::None
            },
            descriptive_metadata: self.descriptive_metadata,
            // Never replaces by itself. The single export replaces a file only when the system's
            // file chooser confirmed its name (`Session::export_to`); batches use their naming.
            collision: CollisionPolicy::Skip,
            size: match self.size_mode {
                SizeMode::Original => OutputSize::Original,
                SizeMode::LongEdge => OutputSize::LongEdge {
                    pixels: self.long_edge,
                },
                SizeMode::Fit => OutputSize::Fit {
                    width: self.fit_width,
                    height: self.fit_height,
                },
            },
            sharpening: self.sharpening.filter(|_| !hdr),
            color_space: self.color_space,
            upscale: self.upscale.filter(|_| !hdr),
        }
    }

    /// Go back to a JPEG when the chosen plugin format cannot be exported with `plugins`, as
    /// after the plugin was removed, turned off or updated. The error says why.
    pub fn replace_unavailable_format(&mut self, plugins: &PluginSet) -> Result<(), ExportError> {
        let available = plugins.check_format(&self.core().format);
        if available.is_err() {
            self.kind = ExportKind::Jpeg;
        }
        available
    }

    pub fn extension(&self) -> String {
        self.core().format.file_extension().to_owned()
    }

    /// A file name for exporting `source`: only its stem is used, so a private
    /// directory name never leaks into the suggestion.
    pub fn suggested_file_name(&self, source: &Path) -> String {
        FileNameTemplate::default().file_name(
            &PhotoNameInfo::from_path(source),
            1,
            self.core().format.file_extension(),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rohditor_core::{OutputMedium, OutputSharpeningStrength};

    #[test]
    fn options_map_to_ui_independent_core_settings() {
        let settings = ExportOptions {
            kind: ExportKind::Png,
            jpeg_quality: 42,
            hdr_headroom_stops: 3,
            bit_depth: BitDepth::Sixteen,
            tiff_compression: TiffCompression::None,
            size_mode: SizeMode::Fit,
            long_edge: 1000,
            fit_width: 1200,
            fit_height: 800,
            upscale: Some(UpscaleFactor::X2),
            sharpening: None,
            color_space: ExportColorSpace::DisplayP3,
            dither: true,
            safe_metadata: false,
            descriptive_metadata: false,
        }
        .core();

        assert_eq!(
            settings.format,
            ExportFormat::Png {
                bit_depth: PngBitDepth::Sixteen
            }
        );
        assert_eq!(settings.color_space, ExportColorSpace::DisplayP3);
        assert_eq!(settings.upscale, Some(UpscaleFactor::X2));
        assert_eq!(settings.dithering, DitherMode::Ordered8x8);
        assert_eq!(settings.metadata, ExportMetadataPolicy::None);
        assert!(!settings.descriptive_metadata);
        assert_eq!(settings.collision, CollisionPolicy::Skip);
        assert_eq!(
            settings.size,
            OutputSize::Fit {
                width: 1200,
                height: 800
            }
        );
    }

    #[test]
    fn a_gain_map_jpeg_carries_the_headroom_and_drops_what_it_cannot_do() {
        let mut options = ExportOptions::with_jpeg_quality(88);
        options.sharpening = Some(OutputSharpening {
            medium: OutputMedium::Screen,
            strength: OutputSharpeningStrength::Standard,
        });
        options.upscale = Some(UpscaleFactor::X4);
        options.kind = ExportKind::GainMapJpeg;
        options.hdr_headroom_stops = 3;
        let settings = options.core();
        assert_eq!(
            settings.format,
            ExportFormat::GainMapJpeg {
                quality: 88,
                headroom_stops: 3
            }
        );
        assert_eq!((settings.sharpening, settings.upscale), (None, None));
        assert!(settings.validate().is_ok());
        assert_eq!(options.extension(), "jpg");

        // Back to a JPEG, the remembered choices apply again.
        options.kind = ExportKind::Jpeg;
        let settings = options.core();
        assert_eq!(settings.upscale, Some(UpscaleFactor::X4));
        assert!(settings.sharpening.is_some());
    }

    #[test]
    fn tiff_options_share_the_bit_depth_and_carry_the_compression() {
        let mut options = ExportOptions::with_jpeg_quality(90);
        options.kind = ExportKind::Tiff;
        options.bit_depth = BitDepth::Sixteen;
        options.tiff_compression = TiffCompression::Lzw;
        assert_eq!(
            options.core().format,
            ExportFormat::Tiff {
                bit_depth: OutputBitDepth::Sixteen,
                compression: TiffCompression::Lzw,
            }
        );
        assert_eq!(options.extension(), "tif");
        assert_eq!(
            options.suggested_file_name(Path::new("/photos/DSC00001.ARW")),
            "DSC00001-edited.tif"
        );
    }

    #[test]
    fn export_name_uses_only_the_source_stem() {
        let options = ExportOptions::with_jpeg_quality(90);
        assert_eq!(
            options.suggested_file_name(Path::new("/private/photos/DSC00001.ARW")),
            "DSC00001-edited.jpg"
        );
        assert_eq!(
            options.suggested_file_name(Path::new(".hidden")),
            ".hidden-edited.jpg"
        );
    }

    #[test]
    fn a_plugin_format_is_saved_with_its_choices_and_replaced_when_unavailable() {
        use rohditor_edit::PluginParamValue;

        let (plugins, mut format) = crate::coordinator::test_support::fixture_export_format("dump");
        (format.params).insert("level".to_owned(), PluginParamValue::Number(4.5));
        let options = ExportOptions {
            kind: ExportKind::Plugin(format.clone()),
            ..ExportOptions::default()
        };
        assert_eq!(options.core().format, ExportFormat::Plugin(format));
        assert_eq!(options.extension(), "dump");
        let json = serde_json::to_string(&options).expect("saved");
        let mut loaded: ExportOptions = serde_json::from_str(&json).expect("loaded");
        assert_eq!(loaded, options);

        assert!(loaded.replace_unavailable_format(&plugins).is_ok());
        assert_eq!(loaded, options);
        let error = loaded
            .replace_unavailable_format(&PluginSet::default())
            .expect_err("no such plugin");
        assert!(error.to_string().contains("test.export"), "{error}");
        assert_eq!(loaded.kind, ExportKind::Jpeg);
    }

    #[test]
    fn choices_saved_with_the_removed_replace_switch_still_load() {
        // Export settings and presets written before the switch was removed carry an
        // `overwrite` flag, which is ignored and never replaces a file.
        let saved = r#"{"kind":"png","overwrite":true}"#;
        let options: ExportOptions = serde_json::from_str(saved).expect("old settings load");
        assert_eq!(options.kind, ExportKind::Png);
        assert_eq!(options.core().collision, CollisionPolicy::Skip);
    }
}
