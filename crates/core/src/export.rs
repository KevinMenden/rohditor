//! File encoding boundary for quantized display results.
//!
//! The quantized [`ExportImage`] and format settings live in `types.rs` so the
//! CPU pipeline can produce a codec-independent result. This module owns only
//! format dispatch (JPEG, PNG, TIFF, and the formats of plugins in `plugin_format.rs`) and
//! transactional destination writes.
//! Metadata construction lives in `exif.rs` and `descriptive.rs`, TIFF encoding in
//! `tiff_output.rs`, and gain-map JPEG assembly in `gain_map_jpeg/`.

use std::io;
use std::path::{Path, PathBuf};

use image::codecs::jpeg::JpegEncoder;
use image::codecs::png::PngEncoder;
use image::{ExtendedColorType, ImageEncoder};
use thiserror::Error;

use crate::PluginSet;
use crate::output::{WriteSeek, write_transactionally};

mod descriptive;
mod exif;
mod gain_map_jpeg;
mod icc;
mod jpeg_segments;
mod naming;
mod plugin_format;
mod png_chunks;
mod sharpening;
mod tiff_output;
mod types;
mod upscale;

pub use descriptive::{DescriptiveMetadata, ExportSource};
use exif::EmbeddedMetadata;
pub use gain_map_jpeg::{GainMapExportImage, export_gain_map_image};
use icc::icc_profile;
pub use naming::*;
pub use plugin_format::PluginFormat;
pub use rohditor_neural::UpscaleFactor;
pub use sharpening::*;
pub use types::*;
pub use upscale::upscale_export_image;

#[derive(Debug, Error)]
pub enum ExportError {
    #[error("invalid export settings: {reason}")]
    InvalidSettings { reason: String },

    #[error(
        "export format requires {required}-bit RGB samples, but the rendered image contains {actual}-bit samples"
    )]
    WrongBitDepth { required: u8, actual: u8 },

    #[error("invalid export image layout: {reason}")]
    InvalidImageLayout { reason: String },

    #[error("output {path} already exists; explicitly enable overwrite to replace it")]
    AlreadyExists { path: PathBuf },

    #[error("could not {operation} export path {path}: {source}")]
    DestinationIo {
        operation: &'static str,
        path: PathBuf,
        #[source]
        source: io::Error,
    },

    #[error("could not configure {format} metadata: {reason}")]
    MetadataConfiguration {
        format: &'static str,
        reason: String,
    },

    #[error("could not encode {format} output {path}: {source}")]
    Encoding {
        format: &'static str,
        path: PathBuf,
        #[source]
        source: image::ImageError,
    },

    #[error("could not encode TIFF output {path}: {source}")]
    TiffEncoding {
        path: PathBuf,
        #[source]
        source: ::tiff::TiffError,
    },

    #[error("could not encode DNG output {path}: {source}")]
    DngEncoding {
        path: PathBuf,
        #[source]
        source: rohditor_raw::DngWriteError,
    },

    #[error("the export format {format} of the plugin {plugin_id} is not available: {reason}")]
    PluginFormatUnavailable {
        format: String,
        plugin_id: String,
        reason: String,
    },

    #[error("could not encode {format} output: {source}")]
    PluginEncoding {
        format: String,
        #[source]
        source: rohditor_plugin::RunError,
    },

    /// Only a plugin format can be cancelled while it encodes.
    #[error("the export was cancelled")]
    Cancelled,
}

/// Encode an already quantized display image, embedding the ICC profile of its color space, and commit it transactionally.
///
/// `source` is the photo's RAW information, or an [`ExportSource`] that adds what the
/// photographer wrote about it, embedded as XMP and the EXIF fields each format supports.
///
/// Pixels are first written to a uniquely created sibling file. The destination
/// is changed only after encoding, flushing, and file synchronization succeed.
///
/// A plugin format needs [`export_image_with_plugins`].
pub fn export_image<'a>(
    destination: &Path,
    image: &ExportImage,
    source: impl Into<ExportSource<'a>>,
    settings: &ExportSettings,
) -> Result<ExportReport, ExportError> {
    export_image_with_plugins(
        destination,
        image,
        source,
        settings,
        &PluginSet::default(),
        &|| false,
    )
}

/// As [`export_image`], with `plugins` to encode the formats they provide. `cancelled` is polled
/// while a plugin encodes; cancelling ends with [`ExportError::Cancelled`] and writes nothing.
pub fn export_image_with_plugins<'a>(
    destination: &Path,
    image: &ExportImage,
    source: impl Into<ExportSource<'a>>,
    settings: &ExportSettings,
    plugins: &PluginSet,
    cancelled: &(dyn Fn() -> bool + Sync),
) -> Result<ExportReport, ExportError> {
    settings.validate_destination(destination)?;
    if let ExportFormat::GainMapJpeg { .. } = settings.format {
        return Err(ExportError::InvalidSettings {
            reason: "a gain-map JPEG needs a gain map; export it with export_gain_map_image"
                .to_owned(),
        });
    }
    validate_image(image, &settings.format)?;

    let width = output_dimension("width", image.width())?;
    let height = output_dimension("height", image.height())?;
    let icc_profile = icc_profile(image.color_space());
    let metadata = EmbeddedMetadata::new(source.into(), settings, width, height);

    let bytes_written = write_transactionally(
        destination,
        settings.collision.replaces_existing(),
        |writer| {
            if let ExportFormat::Plugin(format) = &settings.format {
                let file = plugin_format::encode(
                    format,
                    image,
                    &icc_profile,
                    metadata.as_ref(),
                    plugins,
                    cancelled,
                )?;
                return write_file(writer, destination, &file);
            }
            encode(
                writer,
                destination,
                image,
                &settings.format,
                width,
                height,
                &icc_profile,
                metadata.as_ref(),
            )
        },
    )?;

    Ok(ExportReport {
        width: image.width(),
        height: image.height(),
        bit_depth: image.bit_depth(),
        bytes_written,
        metadata_embedded: metadata.is_some(),
    })
}

/// A pixel dimension as the `u32` every file format stores.
fn output_dimension(axis: &str, value: usize) -> Result<u32, ExportError> {
    u32::try_from(value).map_err(|_| ExportError::InvalidSettings {
        reason: format!("output {axis} {value} does not fit in a file format"),
    })
}

fn validate_image(image: &ExportImage, format: &ExportFormat) -> Result<(), ExportError> {
    // The color space is part of the image type and every `DisplayColorSpace`
    // has an embeddable ICC profile, so only layout and depth need checking.
    let required = format.bit_depth();
    let actual = image.bit_depth();
    if required != actual {
        return Err(ExportError::WrongBitDepth {
            required: required.bits(),
            actual: actual.bits(),
        });
    }
    let expected_stride =
        image
            .width()
            .checked_mul(3)
            .ok_or_else(|| ExportError::InvalidImageLayout {
                reason: "RGB row-stride calculation overflowed".to_owned(),
            })?;
    if image.row_stride() != expected_stride {
        return Err(ExportError::InvalidImageLayout {
            reason: format!(
                "encoders require tightly packed RGB rows, received stride {} instead of {expected_stride}",
                image.row_stride()
            ),
        });
    }
    Ok(())
}

#[allow(clippy::too_many_arguments)]
fn encode(
    writer: &mut dyn WriteSeek,
    destination: &Path,
    image: &ExportImage,
    format: &ExportFormat,
    width: u32,
    height: u32,
    icc_profile: &[u8],
    metadata: Option<&EmbeddedMetadata<'_>>,
) -> Result<(), ExportError> {
    // JPEG and PNG embed one standalone EXIF blob; TIFF writes tags directly.
    let exif = metadata.map(EmbeddedMetadata::to_exif_blob);
    let icc_profile = icc_profile.to_vec();
    match (format, image) {
        (ExportFormat::Jpeg { quality }, ExportImage::Rgb8(image)) => {
            // In memory first: the encoder cannot write XMP, so it is spliced in.
            let mut jpeg = Vec::new();
            let mut encoder = JpegEncoder::new_with_quality(&mut jpeg, *quality);
            configure_metadata(&mut encoder, "JPEG", icc_profile, exif)?;
            encoder
                .write_image(image.data(), width, height, ExtendedColorType::Rgb8)
                .map_err(|source| ExportError::Encoding {
                    format: "JPEG",
                    path: destination.to_owned(),
                    source,
                })?;
            if let Some(descriptive) = metadata.and_then(|metadata| metadata.descriptive) {
                let segment = jpeg_segments::xmp_segment(&descriptive.xmp_packet())?;
                let position = jpeg_segments::app_insertion_point(&jpeg)?;
                jpeg = jpeg_segments::insert(&jpeg, position, &[&segment]);
            }
            write_file(writer, destination, &jpeg)
        }
        (
            ExportFormat::Png {
                bit_depth: PngBitDepth::Eight,
            },
            ExportImage::Rgb8(image),
        ) => encode_png(
            writer,
            destination,
            image.data(),
            width,
            height,
            ExtendedColorType::Rgb8,
            icc_profile,
            exif,
            metadata,
        ),
        (
            ExportFormat::Png {
                bit_depth: PngBitDepth::Sixteen,
            },
            ExportImage::Rgb16(image),
        ) => encode_png(
            writer,
            destination,
            bytemuck::cast_slice(image.data()),
            width,
            height,
            ExtendedColorType::Rgb16,
            icc_profile,
            exif,
            metadata,
        ),
        (ExportFormat::Tiff { compression, .. }, image) => tiff_output::encode_tiff(
            writer,
            image,
            width,
            height,
            *compression,
            &icc_profile,
            metadata,
        )
        .map_err(|source| ExportError::TiffEncoding {
            path: destination.to_owned(),
            source,
        }),
        _ => Err(ExportError::WrongBitDepth {
            required: format.bit_depth().bits(),
            actual: image.bit_depth().bits(),
        }),
    }
}

/// Write an encoded `file` in one piece.
fn write_file(
    writer: &mut dyn WriteSeek,
    destination: &Path,
    file: &[u8],
) -> Result<(), ExportError> {
    writer
        .write_all(file)
        .map_err(|source| ExportError::DestinationIo {
            operation: "write",
            path: destination.to_owned(),
            source,
        })
}

#[allow(clippy::too_many_arguments)]
fn encode_png(
    writer: &mut dyn WriteSeek,
    destination: &Path,
    data: &[u8],
    width: u32,
    height: u32,
    color_type: ExtendedColorType,
    icc_profile: Vec<u8>,
    exif: Option<Vec<u8>>,
    metadata: Option<&EmbeddedMetadata<'_>>,
) -> Result<(), ExportError> {
    // In memory first: the encoder cannot write XMP, so it is spliced in.
    let mut png = Vec::new();
    let mut encoder = PngEncoder::new(&mut png);
    configure_metadata(&mut encoder, "PNG", icc_profile, exif)?;
    encoder
        .write_image(data, width, height, color_type)
        .map_err(|source| ExportError::Encoding {
            format: "PNG",
            path: destination.to_owned(),
            source,
        })?;
    if let Some(descriptive) = metadata.and_then(|metadata| metadata.descriptive) {
        png = png_chunks::insert_xmp(&png, &descriptive.xmp_packet())?;
    }
    write_file(writer, destination, &png)
}

fn configure_metadata<E: ImageEncoder>(
    encoder: &mut E,
    format: &'static str,
    icc_profile: Vec<u8>,
    exif: Option<Vec<u8>>,
) -> Result<(), ExportError> {
    encoder
        .set_icc_profile(icc_profile)
        .map_err(|error| ExportError::MetadataConfiguration {
            format,
            reason: error.to_string(),
        })?;
    if let Some(exif) = exif {
        encoder
            .set_exif_metadata(exif)
            .map_err(|error| ExportError::MetadataConfiguration {
                format,
                reason: error.to_string(),
            })?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    use super::{
        CollisionPolicy, ExportColorSpace, ExportFormat, ExportMetadataPolicy, ExportSettings,
        OutputMedium, OutputSharpening, OutputSharpeningStrength, OutputSize, PngBitDepth,
        UpscaleFactor,
    };
    use crate::DitherMode;

    #[test]
    fn settings_validate_quality_and_extensions() {
        let invalid = ExportSettings {
            format: ExportFormat::Jpeg { quality: 0 },
            ..ExportSettings::default()
        };
        assert!(invalid.validate().is_err());

        let png = ExportSettings {
            format: ExportFormat::Png {
                bit_depth: PngBitDepth::Sixteen,
            },
            ..ExportSettings::default()
        };
        assert!(png.validate_destination(Path::new("photo.PNG")).is_ok());
        assert!(png.validate_destination(Path::new("photo.jpg")).is_err());
    }

    #[test]
    fn settings_round_trip_without_cli_or_ui_types() {
        let settings = ExportSettings {
            format: ExportFormat::Jpeg { quality: 93 },
            dithering: DitherMode::Ordered8x8,
            metadata: ExportMetadataPolicy::None,
            descriptive_metadata: false,
            collision: CollisionPolicy::Overwrite,
            size: OutputSize::Fit {
                width: 2048,
                height: 1365,
            },
            sharpening: Some(OutputSharpening {
                medium: OutputMedium::Glossy,
                strength: OutputSharpeningStrength::High,
            }),
            color_space: ExportColorSpace::DisplayP3,
            upscale: Some(UpscaleFactor::X2),
        };
        let json = serde_json::to_string(&settings).expect("serialize export settings");
        let decoded: ExportSettings =
            serde_json::from_str(&json).expect("deserialize export settings");
        assert_eq!(decoded, settings);
    }
}
