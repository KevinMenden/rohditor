//! Gain-map JPEG files: an SDR base with an appended gain-map JPEG, readable as HDR by Apple
//! (ISO 21496-1) and by Android and Chrome (Ultra HDR).
//!
//! Layout, as libultrahdr writes it:
//!
//! - Primary image: the base JPEG from the `image` encoder (JFIF, ICC, EXIF), then the
//!   container XMP (a `GContainer` directory naming the gain map and its length, together with
//!   the photo's title, keywords and so on, because a JPEG holds one XMP packet), the
//!   version-only ISO 21496-1 APP2 segment, and the MPF index pointing at the second image.
//! - Gain-map image, appended after the primary's EOI: a grayscale JPEG with the `hdrgm:`
//!   XMP and the full ISO 21496-1 metadata in APP2.
//!
//! Both images are encoded and spliced in memory, so the file is then committed with the same
//! transactional write as every other export.

mod mpf;

use std::path::Path;

use image::codecs::jpeg::JpegEncoder;
use image::{ExtendedColorType, ImageEncoder};
use rohditor_gainmap::{GainMapImage, GainMapMetadata, iso21496, xmp};
use rohditor_image::DisplayRgbImage;

use super::descriptive::DC_NAMESPACE;
use super::exif::EmbeddedMetadata;
use super::icc::icc_profile;
use super::jpeg_segments::{
    self as segments, APP1, APP2, ISO_SIGNATURE, XMP_SIGNATURE, app_segment, xmp_segment,
};
use super::{
    DescriptiveMetadata, ExportError, ExportFormat, ExportReport, ExportSettings, ExportSource,
    OutputBitDepth, configure_metadata, output_dimension,
};
use crate::output::write_transactionally;

const FORMAT: &str = "gain-map JPEG";

/// What a gain-map JPEG holds: the 8-bit SDR base (its color space selects the ICC profile),
/// the encoded single-channel gain map and the metadata that decodes it.
#[derive(Debug)]
pub struct GainMapExportImage {
    pub base: DisplayRgbImage<u8>,
    pub gain_map: GainMapImage,
    pub metadata: GainMapMetadata,
}

/// Encode a gain-map export as one JPEG file and commit it transactionally.
///
/// `settings.format` must be [`ExportFormat::GainMapJpeg`]; its quality applies to both the
/// base and the gain map. The photo's metadata follows the settings, while the gain-map
/// metadata is always written, because it is functional rather than personal.
pub fn export_gain_map_image<'a>(
    destination: &Path,
    image: &GainMapExportImage,
    source: impl Into<ExportSource<'a>>,
    settings: ExportSettings,
) -> Result<ExportReport, ExportError> {
    let source = source.into();
    settings.validate_destination(destination)?;
    let ExportFormat::GainMapJpeg {
        quality,
        headroom_stops,
    } = settings.format
    else {
        return Err(ExportError::InvalidSettings {
            reason: format!(
                "{} settings cannot write a gain-map image",
                settings.format.description()
            ),
        });
    };
    // The map was computed for some headroom; refuse settings that claim another one.
    if image.metadata.alternate_hdr_headroom_log2 != f32::from(headroom_stops) {
        return Err(ExportError::InvalidSettings {
            reason: format!(
                "the gain map was computed for {} stops of headroom, but the settings ask for {headroom_stops}",
                image.metadata.alternate_hdr_headroom_log2
            ),
        });
    }
    let base = &image.base;
    if Some(base.row_stride()) != base.width().checked_mul(3) {
        return Err(ExportError::InvalidImageLayout {
            reason: format!(
                "the gain-map JPEG base needs tightly packed RGB rows, received stride {}",
                base.row_stride()
            ),
        });
    }
    let width = output_dimension("width", base.width())?;
    let height = output_dimension("height", base.height())?;
    let metadata = EmbeddedMetadata::new(source, &settings, width, height);
    let primary = encode_jpeg(
        base.data(),
        width,
        height,
        ExtendedColorType::Rgb8,
        quality,
        Some(icc_profile(base.color_space())),
        metadata.as_ref().map(EmbeddedMetadata::to_exif_blob),
    )?;
    let gain_map = gain_map_jpeg(&image.gain_map, &image.metadata, quality)?;
    let descriptive = metadata.as_ref().and_then(|metadata| metadata.descriptive);
    let file = assemble(&primary, &gain_map, descriptive)?;

    let bytes_written = write_transactionally(
        destination,
        settings.collision.replaces_existing(),
        |writer| {
            writer
                .write_all(&file)
                .map_err(|source| ExportError::DestinationIo {
                    operation: "write",
                    path: destination.to_owned(),
                    source,
                })
        },
    )?;
    Ok(ExportReport {
        width: base.width(),
        height: base.height(),
        bit_depth: OutputBitDepth::Eight,
        bytes_written,
        metadata_embedded: metadata.is_some(),
    })
}

/// The grayscale gain-map JPEG with its `hdrgm:` XMP and ISO 21496-1 metadata.
fn gain_map_jpeg(
    map: &GainMapImage,
    metadata: &GainMapMetadata,
    quality: u8,
) -> Result<Vec<u8>, ExportError> {
    if map.channels() != 1 {
        return Err(assembly_error(format!(
            "{}-channel gain maps are not supported",
            map.channels()
        )));
    }
    let metadata_error = |error: rohditor_gainmap::GainMapError| assembly_error(error.to_string());
    let xmp = xmp::to_string(metadata).map_err(metadata_error)?;
    let iso = iso21496::to_bytes(metadata).map_err(metadata_error)?;
    let jpeg = encode_jpeg(
        map.data(),
        output_dimension("gain-map width", map.width())?,
        output_dimension("gain-map height", map.height())?,
        ExtendedColorType::L8,
        quality,
        None,
        None,
    )?;
    let xmp = app_segment(APP1, XMP_SIGNATURE, xmp.as_bytes())?;
    let iso = app_segment(APP2, ISO_SIGNATURE, &iso)?;
    let position = segments::app_insertion_point(&jpeg)?;
    Ok(segments::insert(&jpeg, position, &[&xmp, &iso]))
}

/// The primary JPEG with the container XMP, ISO version and MPF index, followed by the gain map.
fn assemble(
    primary: &[u8],
    gain_map: &[u8],
    descriptive: Option<&DescriptiveMetadata>,
) -> Result<Vec<u8>, ExportError> {
    let xmp = xmp_segment(&container_xmp(gain_map.len(), descriptive))?;
    let iso = app_segment(APP2, ISO_SIGNATURE, &iso21496::version_only_bytes())?;
    let position = segments::app_insertion_point(primary)?;
    // Every length is known before the MPF segment is built, so nothing needs patching.
    let mpf_start = position + xmp.len() + iso.len();
    let primary_size = primary.len() + xmp.len() + iso.len() + mpf::SEGMENT_LEN;
    let tiff_header = mpf_start + mpf::HEADER_LEN;
    let mpf = mpf::segment(primary_size, gain_map.len(), primary_size - tiff_header)?;
    let mut file = segments::insert(primary, position, &[&xmp, &iso, &mpf]);
    debug_assert_eq!(file.len(), primary_size);
    file.extend_from_slice(gain_map);
    Ok(file)
}

/// The primary image's XMP: the Ultra HDR `GContainer` directory of the two images, and the
/// photo's `descriptive` metadata.
fn container_xmp(gain_map_length: usize, descriptive: Option<&DescriptiveMetadata>) -> String {
    let (dc_binding, dc_properties) = descriptive.map_or_else(Default::default, |descriptive| {
        (
            format!(" xmlns:dc=\"{DC_NAMESPACE}\""),
            descriptive.dublin_core(),
        )
    });
    format!(
        concat!(
            "<x:xmpmeta xmlns:x=\"adobe:ns:meta/\" x:xmptk=\"Adobe XMP Core 5.1.2\">",
            "<rdf:RDF xmlns:rdf=\"http://www.w3.org/1999/02/22-rdf-syntax-ns#\">",
            "<rdf:Description rdf:about=\"\"",
            " xmlns:Container=\"http://ns.google.com/photos/1.0/container/\"",
            " xmlns:Item=\"http://ns.google.com/photos/1.0/container/item/\"",
            " xmlns:hdrgm=\"{hdrgm}\"{dc_binding} hdrgm:Version=\"1.0\">",
            "{dc_properties}<Container:Directory><rdf:Seq>",
            "<rdf:li rdf:parseType=\"Resource\">",
            "<Container:Item Item:Semantic=\"Primary\" Item:Mime=\"image/jpeg\"/>",
            "</rdf:li>",
            "<rdf:li rdf:parseType=\"Resource\">",
            "<Container:Item Item:Semantic=\"GainMap\" Item:Mime=\"image/jpeg\"",
            " Item:Length=\"{length}\"/>",
            "</rdf:li>",
            "</rdf:Seq></Container:Directory>",
            "</rdf:Description></rdf:RDF></x:xmpmeta>"
        ),
        hdrgm = xmp::HDRGM_NAMESPACE,
        length = gain_map_length,
        dc_binding = dc_binding,
        dc_properties = dc_properties,
    )
}

fn encode_jpeg(
    samples: &[u8],
    width: u32,
    height: u32,
    color: ExtendedColorType,
    quality: u8,
    icc_profile: Option<Vec<u8>>,
    exif: Option<Vec<u8>>,
) -> Result<Vec<u8>, ExportError> {
    let mut bytes = Vec::new();
    let mut encoder = JpegEncoder::new_with_quality(&mut bytes, quality);
    if let Some(icc_profile) = icc_profile {
        configure_metadata(&mut encoder, FORMAT, icc_profile, exif)?;
    }
    encoder
        .write_image(samples, width, height, color)
        .map_err(|error| assembly_error(format!("JPEG encoding failed: {error}")))?;
    Ok(bytes)
}

fn assembly_error(reason: impl Into<String>) -> ExportError {
    ExportError::MetadataConfiguration {
        format: FORMAT,
        reason: reason.into(),
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests;
