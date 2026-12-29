//! JPEG encoding, shared by plain JPEG exports and both images of a gain-map JPEG.

use jpeg_encoder::{ColorType, Encoder, EncodingError, SamplingFactor};

use super::ExportError;

/// Encode tightly packed 8-bit `samples` as a baseline JPEG with full-resolution color (4:4:4).
///
/// The APPn segments come right after SOI: JFIF, then `exif` (a standalone EXIF blob), then
/// `icc_profile`. The encoder writes no XMP; callers splice it in with `jpeg_segments`.
pub(super) fn encode_jpeg(
    samples: &[u8],
    width: u32,
    height: u32,
    color: ColorType,
    quality: u8,
    icc_profile: Option<&[u8]>,
    exif: Option<&[u8]>,
) -> Result<Vec<u8>, ExportError> {
    let (Ok(jpeg_width), Ok(jpeg_height)) = (u16::try_from(width), u16::try_from(height)) else {
        return Err(ExportError::InvalidSettings {
            reason: format!(
                "a JPEG holds at most {max} x {max} pixels, but the output has {width} x {height}",
                max = u16::MAX
            ),
        });
    };
    let mut jpeg = Vec::new();
    let mut encoder = Encoder::new(&mut jpeg, quality);
    // Below quality 90 the encoder would halve the color resolution by default.
    encoder.set_sampling_factor(SamplingFactor::F_1_1);
    if let Some(exif) = exif {
        encoder.add_exif_metadata(exif).map_err(metadata_error)?;
    }
    if let Some(icc_profile) = icc_profile {
        encoder
            .add_icc_profile(icc_profile)
            .map_err(metadata_error)?;
    }
    encoder
        .encode(samples, jpeg_width, jpeg_height, color)
        .map_err(|source| ExportError::JpegEncoding { source })?;
    Ok(jpeg)
}

fn metadata_error(error: EncodingError) -> ExportError {
    ExportError::MetadataConfiguration {
        format: "JPEG",
        reason: error.to_string(),
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use image::ImageFormat;
    use image::codecs::jpeg::JpegEncoder;

    use super::*;

    /// Root mean square error of the decoded `jpeg` against the RGB `source`.
    fn rms_error(jpeg: &[u8], source: &[u8]) -> f64 {
        let decoded = image::load_from_memory_with_format(jpeg, ImageFormat::Jpeg)
            .unwrap()
            .into_rgb8();
        assert_eq!(decoded.as_raw().len(), source.len());
        let sum: f64 = decoded
            .iter()
            .zip(source)
            .map(|(&a, &b)| (f64::from(a) - f64::from(b)).powi(2))
            .sum();
        (sum / source.len() as f64).sqrt()
    }

    /// Gradients with fine color detail, so that reduced color resolution would show.
    fn picture(width: usize, height: usize) -> Vec<u8> {
        (0..height)
            .flat_map(|y| {
                (0..width).flat_map(move |x| {
                    let detail = (x * 31 + y * 17) % 23;
                    let stripe = if x % 2 == 0 { 60 } else { 0 };
                    [
                        (x * 150 / width + detail + stripe) as u8,
                        (y * 200 / height + detail) as u8,
                        (220 - x * 150 / width - stripe) as u8,
                    ]
                })
            })
            .collect()
    }

    #[test]
    fn is_as_close_to_the_source_as_the_image_crate() {
        // Neither side is a multiple of the 8-pixel blocks.
        let (width, height) = (203, 117);
        let source = picture(width as usize, height as usize);
        for quality in [30, 75, 89, 90, 100] {
            let jpeg = encode_jpeg(&source, width, height, ColorType::Rgb, quality, None, None);
            let mut reference = Vec::new();
            JpegEncoder::new_with_quality(&mut reference, quality)
                .encode(&source, width, height, image::ExtendedColorType::Rgb8)
                .unwrap();
            let error = rms_error(&jpeg.unwrap(), &source);
            let reference_error = rms_error(&reference, &source);
            assert!(
                error <= reference_error * 1.02,
                "quality {quality}: error {error}, image crate {reference_error}"
            );
        }
    }

    #[test]
    fn rejects_sides_a_jpeg_cannot_hold() {
        let samples = vec![0; 65_536];
        let error = encode_jpeg(&samples, 65_536, 1, ColorType::Luma, 90, None, None).unwrap_err();
        assert!(error.to_string().contains("65536 x 1"), "{error}");
        assert!(encode_jpeg(&samples, 65_535, 1, ColorType::Luma, 90, None, None).is_ok());
    }
}
