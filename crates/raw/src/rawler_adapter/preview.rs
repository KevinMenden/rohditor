//! The embedded preview of a RAW file: found, size-checked against the decoder limits and
//! decoded only as far as its dimensions. Where the file's own JPEG cannot be found, `rawler`
//! decodes the preview.

use std::io::Cursor;
use std::path::Path;
use std::sync::Arc;

use image::ImageDecoder as _;
use rawler::decoders::{Decoder, FormatHint, RawDecodeParams};
use rawler::formats::tiff::reader::{GenericTiffReader, TiffReader};
use rawler::rawsource::RawSource;
use rawler::tags::ExifTag;

use crate::{DecoderLimits, EmbeddedPreviewInfo, EncodedPreview, EncodedPreviewFormat, RawError};

use super::embedded_jpeg::embedded_jpeg;
use super::map_rawler_error;

/// The preview as it was loaded from the file.
#[derive(Debug)]
pub(super) enum LoadedPreview {
    Missing,
    /// A JPEG, normally the file's own bytes.
    Encoded(EncodedPreview),
    /// A picture whose own bytes cannot be handed on. It is encoded only when somebody asks for
    /// the bytes, because that takes longer than everything else a probe does.
    Decoded(image::DynamicImage),
}

impl LoadedPreview {
    pub(super) fn info(&self) -> Option<EmbeddedPreviewInfo> {
        match self {
            Self::Missing => None,
            Self::Encoded(preview) => Some(EmbeddedPreviewInfo {
                width: preview.width,
                height: preview.height,
                color_type: preview.color_type.clone(),
            }),
            Self::Decoded(image) => Some(EmbeddedPreviewInfo {
                width: image.width(),
                height: image.height(),
                color_type: format!("{:?}", image.color()),
            }),
        }
    }

    /// The preview as a JPEG, which a decoded one becomes and stays.
    pub(super) fn encoded(
        &mut self,
        path: &Path,
        limits: DecoderLimits,
    ) -> Result<Option<EncodedPreview>, RawError> {
        if let Self::Decoded(image) = self {
            *self = Self::Encoded(encode(image, path, limits)?);
        }
        Ok(match self {
            Self::Encoded(preview) => Some(preview.clone()),
            Self::Missing | Self::Decoded(_) => None,
        })
    }
}

pub(super) fn load_preview(
    decoder: &dyn Decoder,
    source: &RawSource,
    params: &RawDecodeParams,
    format_hint: FormatHint,
    path: &Path,
    limits: DecoderLimits,
) -> Result<LoadedPreview, RawError> {
    if format_hint == FormatHint::ARW {
        return match sony_embedded_jpeg(source, path)? {
            Some(bytes) => original_preview(bytes, path, limits).map(LoadedPreview::Encoded),
            None => Ok(LoadedPreview::Missing),
        };
    }
    if let Some(bytes) = embedded_jpeg(source, format_hint) {
        match original_preview(bytes, path, limits) {
            // Not a JPEG after all; `rawler` may still make sense of the file.
            Err(RawError::Corrupt { .. }) => {}
            result => return result.map(LoadedPreview::Encoded),
        }
    }

    let Some(image) = decoded_preview(decoder, source, params, format_hint, path)? else {
        return Ok(LoadedPreview::Missing);
    };
    validate_preview_dimensions(
        image.width() as usize,
        image.height() as usize,
        path,
        limits,
    )?;
    Ok(LoadedPreview::Decoded(image))
}

/// The file's own JPEG, decoded only as far as its header.
fn original_preview(
    bytes: &[u8],
    path: &Path,
    limits: DecoderLimits,
) -> Result<EncodedPreview, RawError> {
    validate_preview_byte_count(bytes.len(), path, limits)?;
    let decoder = image::codecs::jpeg::JpegDecoder::new(Cursor::new(bytes)).map_err(|error| {
        RawError::Corrupt {
            path: path.to_path_buf(),
            reason: format!("embedded JPEG header cannot be decoded: {error}"),
        }
    })?;
    let (width, height) = decoder.dimensions();
    validate_preview_dimensions(width as usize, height as usize, path, limits)?;
    Ok(EncodedPreview {
        width,
        height,
        color_type: format!("{:?}", decoder.color_type()),
        format: EncodedPreviewFormat::Jpeg,
        bytes: Arc::from(bytes),
        is_original_encoding: true,
    })
}

fn encode(
    image: &image::DynamicImage,
    path: &Path,
    limits: DecoderLimits,
) -> Result<EncodedPreview, RawError> {
    let mut bytes = Vec::new();
    image::codecs::jpeg::JpegEncoder::new_with_quality(&mut bytes, 90)
        .encode_image(image)
        .map_err(|error| RawError::Decode {
            path: path.to_path_buf(),
            reason: format!("could not normalize the embedded preview as JPEG: {error}"),
        })?;
    validate_preview_byte_count(bytes.len(), path, limits)?;
    Ok(EncodedPreview {
        width: image.width(),
        height: image.height(),
        color_type: format!("{:?}", image.color()),
        format: EncodedPreviewFormat::Jpeg,
        bytes: Arc::from(bytes),
        is_original_encoding: false,
    })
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

#[cfg(test)]
mod tests {
    use rawler::RawlerError;
    use rawler::decoders::RawMetadata;
    use rawler::rawimage::RawImage;

    use super::*;

    const PATH: &str = "fixture.raf";

    fn picture() -> image::DynamicImage {
        image::DynamicImage::ImageLuma8(image::GrayImage::from_pixel(6, 4, image::Luma([90])))
    }

    /// A `rawler` decoder whose only answer is [`picture`].
    struct PictureDecoder;

    impl Decoder for PictureDecoder {
        fn raw_image(
            &self,
            _file: &RawSource,
            _params: &RawDecodeParams,
            _dummy: bool,
        ) -> Result<RawImage, RawlerError> {
            unreachable!("only the preview is read")
        }

        fn raw_metadata(
            &self,
            _file: &RawSource,
            _params: &RawDecodeParams,
        ) -> Result<RawMetadata, RawlerError> {
            unreachable!("only the preview is read")
        }

        fn full_image(
            &self,
            _file: &RawSource,
            _params: &RawDecodeParams,
        ) -> Result<Option<image::DynamicImage>, RawlerError> {
            Ok(Some(picture()))
        }

        fn format_dump(&self) -> rawler::analyze::FormatDump {
            unreachable!("only the preview is read")
        }

        fn format_hint(&self) -> FormatHint {
            FormatHint::RAF
        }
    }

    #[test]
    fn a_decoded_preview_is_encoded_only_when_its_bytes_are_asked_for() {
        let mut preview = LoadedPreview::Decoded(picture());
        let info = preview.info().expect("there is a preview");
        assert_eq!((info.width, info.height), (6, 4));
        assert_eq!(info.color_type, "L8");
        assert!(matches!(preview, LoadedPreview::Decoded(_)));

        let encoded = preview
            .encoded(Path::new(PATH), DecoderLimits::default())
            .expect("a small picture can be encoded")
            .expect("there is a preview");
        assert_eq!((encoded.width, encoded.height), (6, 4));
        assert!(!encoded.is_original_encoding);
        assert!(matches!(preview, LoadedPreview::Encoded(_)));
    }

    #[test]
    fn a_jpeg_with_an_unreadable_header_is_left_to_the_decoder() {
        // The header of a RAF points at bytes that only start like a JPEG.
        let mut bytes = vec![0; 200];
        bytes[84..92].copy_from_slice(&[100_u32, 50].map(u32::to_be_bytes).concat());
        bytes[100..103].copy_from_slice(&[0xff, 0xd8, 0xff]);
        let source = RawSource::new_from_slice(&bytes);
        assert!(embedded_jpeg(&source, FormatHint::RAF).is_some());

        let preview = load_preview(
            &PictureDecoder,
            &source,
            &RawDecodeParams::default(),
            FormatHint::RAF,
            Path::new(PATH),
            DecoderLimits::default(),
        )
        .expect("the decoder has a picture");
        assert!(matches!(preview, LoadedPreview::Decoded(_)));
    }
}
