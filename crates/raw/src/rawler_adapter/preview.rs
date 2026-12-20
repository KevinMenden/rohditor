//! The embedded preview of a RAW file: found, size-checked against the decoder limits and
//! decoded only as far as its dimensions.

use std::io::Cursor;
use std::path::Path;
use std::sync::Arc;

use image::ImageDecoder as _;
use rawler::decoders::{Decoder, FormatHint, RawDecodeParams};
use rawler::formats::tiff::reader::{GenericTiffReader, TiffReader};
use rawler::rawsource::RawSource;
use rawler::tags::ExifTag;

use crate::{DecoderLimits, EncodedPreview, EncodedPreviewFormat, RawError};

use super::map_rawler_error;

pub(super) fn encoded_preview(
    decoder: &dyn Decoder,
    source: &RawSource,
    params: &RawDecodeParams,
    format_hint: FormatHint,
    path: &Path,
    limits: DecoderLimits,
) -> Result<Option<EncodedPreview>, RawError> {
    if format_hint == FormatHint::ARW {
        let Some(bytes) = sony_embedded_jpeg(source, path)? else {
            return Ok(None);
        };
        validate_preview_byte_count(bytes.len(), path, limits)?;
        let decoder =
            image::codecs::jpeg::JpegDecoder::new(Cursor::new(bytes)).map_err(|error| {
                RawError::Corrupt {
                    path: path.to_path_buf(),
                    reason: format!("embedded JPEG header cannot be decoded: {error}"),
                }
            })?;
        let (width, height) = decoder.dimensions();
        validate_preview_dimensions(width as usize, height as usize, path, limits)?;
        let color_type = format!("{:?}", decoder.color_type());

        return Ok(Some(EncodedPreview {
            width,
            height,
            color_type,
            format: EncodedPreviewFormat::Jpeg,
            bytes: Arc::from(bytes),
            is_original_encoding: true,
        }));
    }

    let Some(image) = decoded_preview(decoder, source, params, format_hint, path)? else {
        return Ok(None);
    };
    let width = image.width();
    let height = image.height();
    validate_preview_dimensions(width as usize, height as usize, path, limits)?;
    let color_type = format!("{:?}", image.color());
    let mut bytes = Vec::new();
    image::codecs::jpeg::JpegEncoder::new_with_quality(&mut bytes, 90)
        .encode_image(&image)
        .map_err(|error| RawError::Decode {
            path: path.to_path_buf(),
            reason: format!("could not normalize the embedded preview as JPEG: {error}"),
        })?;
    validate_preview_byte_count(bytes.len(), path, limits)?;

    Ok(Some(EncodedPreview {
        width,
        height,
        color_type,
        format: EncodedPreviewFormat::Jpeg,
        bytes: Arc::from(bytes),
        is_original_encoding: false,
    }))
}

pub(super) fn validate_preview_byte_count(
    bytes: usize,
    path: &Path,
    limits: DecoderLimits,
) -> Result<(), RawError> {
    if bytes <= limits.max_preview_bytes {
        Ok(())
    } else {
        Err(RawError::PreviewTooLarge {
            path: path.to_path_buf(),
            actual_bytes: bytes,
            max_bytes: limits.max_preview_bytes,
        })
    }
}

pub(super) fn validate_preview_dimensions(
    width: usize,
    height: usize,
    path: &Path,
    limits: DecoderLimits,
) -> Result<(), RawError> {
    let pixels = width.checked_mul(height);
    if width > 0
        && height > 0
        && width <= limits.max_preview_width
        && height <= limits.max_preview_height
        && pixels.is_some_and(|pixels| pixels <= limits.max_preview_pixels)
    {
        Ok(())
    } else {
        Err(RawError::InvalidPreviewDimensions {
            path: path.to_path_buf(),
            width,
            height,
            max_width: limits.max_preview_width,
            max_height: limits.max_preview_height,
            max_pixels: limits.max_preview_pixels,
        })
    }
}

pub(super) fn sony_embedded_jpeg<'a>(
    source: &'a RawSource,
    path: &Path,
) -> Result<Option<&'a [u8]>, RawError> {
    let tiff = GenericTiffReader::new_with_buffer(source.buf(), 0, 0, None).map_err(|error| {
        RawError::Corrupt {
            path: path.to_path_buf(),
            reason: format!("could not inspect the embedded-preview TIFF tags: {error}"),
        }
    })?;
    let root = tiff.root_ifd();
    let offset = root.get_entry(ExifTag::JPEGInterchangeFormat);
    let length = root.get_entry(ExifTag::JPEGInterchangeFormatLength);
    let (Some(offset), Some(length)) = (offset, length) else {
        if offset.is_some() || length.is_some() {
            return Err(RawError::Corrupt {
                path: path.to_path_buf(),
                reason: "embedded JPEG has an offset or length tag, but not both".to_owned(),
            });
        }
        return Ok(None);
    };

    let offset = usize::try_from(offset.force_u64(0)).map_err(|_| RawError::Corrupt {
        path: path.to_path_buf(),
        reason: "embedded JPEG offset cannot be represented on this system".to_owned(),
    })?;
    let length = usize::try_from(length.force_u64(0)).map_err(|_| RawError::Corrupt {
        path: path.to_path_buf(),
        reason: "embedded JPEG length cannot be represented on this system".to_owned(),
    })?;
    let end = offset
        .checked_add(length)
        .ok_or_else(|| RawError::Corrupt {
            path: path.to_path_buf(),
            reason: "embedded JPEG byte range overflows".to_owned(),
        })?;
    if length == 0 {
        return Err(RawError::Corrupt {
            path: path.to_path_buf(),
            reason: "embedded JPEG has zero length".to_owned(),
        });
    }
    source
        .buf()
        .get(offset..end)
        .map(Some)
        .ok_or_else(|| RawError::Corrupt {
            path: path.to_path_buf(),
            reason: format!(
                "embedded JPEG range {offset}..{end} exceeds the {}-byte file",
                source.buf().len()
            ),
        })
}

pub(super) fn decoded_preview(
    decoder: &dyn Decoder,
    source: &RawSource,
    params: &RawDecodeParams,
    format_hint: FormatHint,
    path: &Path,
) -> Result<Option<image::DynamicImage>, RawError> {
    // Sony's decoder exposes the embedded JPEG through `full_image`; calling
    // its default `preview_image` first only emits a misleading warning.
    if format_hint == FormatHint::ARW {
        return decoder
            .full_image(source, params)
            .map_err(|error| map_rawler_error(path, error));
    }
    let preview = decoder
        .preview_image(source, params)
        .map_err(|error| map_rawler_error(path, error))?;
    if preview.is_some() {
        return Ok(preview);
    }
    decoder
        .full_image(source, params)
        .map_err(|error| map_rawler_error(path, error))
}
