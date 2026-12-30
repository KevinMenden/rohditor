//! JPEG encoding, shared by plain JPEG exports and both images of a gain-map JPEG.
//!
//! Two encoders are used: `jpeg-encoder` where it is clearly faster, and the one of the `image`
//! crate everywhere else (see [`FAST_MAX_QUALITY`]).

use image::codecs::jpeg::JpegEncoder;
use image::{ExtendedColorType, ImageEncoder};

use super::ExportError;

/// The highest quality that `jpeg-encoder` encodes.
///
/// It rounds coefficients exactly, where the `image` crate drops small ones. Above this quality
/// that can double the file size for little gain, and writing the larger file eats up the speed.
/// On other processors than x86-64, `jpeg-encoder` has no SIMD code and is not faster, so it is
/// not used there at all.
#[cfg(target_arch = "x86_64")]
const FAST_MAX_QUALITY: u8 = 95;

/// The error of either encoder.
type EncodingError = Box<dyn std::error::Error + Send + Sync>;

/// The channels of the samples to encode.
#[derive(Clone, Copy, Debug)]
pub(super) enum JpegColor {
    Gray,
    Rgb,
}

/// Encode tightly packed 8-bit `samples` as a baseline JPEG with full-resolution color (4:4:4).
///
/// The APPn segments come right after SOI: JFIF, then `exif` (a standalone EXIF blob), then
/// `icc_profile`. The encoders write no XMP; callers splice it in with `jpeg_segments`.
pub(super) fn encode_jpeg(
    samples: &[u8],
    width: u32,
    height: u32,
    color: JpegColor,
    quality: u8,
    icc_profile: Option<&[u8]>,
    exif: Option<&[u8]>,
) -> Result<Vec<u8>, ExportError> {
    let (Ok(width), Ok(height)) = (u16::try_from(width), u16::try_from(height)) else {
        return Err(ExportError::InvalidSettings {
            reason: format!(
                "a JPEG holds at most {max} x {max} pixels, but the output has {width} x {height}",
                max = u16::MAX
            ),
        });
    };
    let encoding_error = |source| ExportError::JpegEncoding { source };
    #[cfg(target_arch = "x86_64")]
    if quality <= FAST_MAX_QUALITY {
        return encode_fast(samples, width, height, color, quality, icc_profile, exif)
            .map_err(encoding_error);
    }
    encode_with_image_crate(samples, width, height, color, quality, icc_profile, exif)
        .map_err(encoding_error)
}

#[cfg(target_arch = "x86_64")]
fn encode_fast(
    samples: &[u8],
    width: u16,
    height: u16,
    color: JpegColor,
    quality: u8,
    icc_profile: Option<&[u8]>,
    exif: Option<&[u8]>,
) -> Result<Vec<u8>, EncodingError> {
    let color = match color {
        JpegColor::Gray => jpeg_encoder::ColorType::Luma,
        JpegColor::Rgb => jpeg_encoder::ColorType::Rgb,
    };
    let mut jpeg = Vec::new();
    let mut encoder = jpeg_encoder::Encoder::new(&mut jpeg, quality);
    // Below quality 90 the encoder would halve the color resolution by default.
    encoder.set_sampling_factor(jpeg_encoder::SamplingFactor::F_1_1);
    if let Some(exif) = exif {
        encoder.add_exif_metadata(exif)?;
    }
    if let Some(icc_profile) = icc_profile {
        encoder.add_icc_profile(icc_profile)?;
    }
    encoder.encode(samples, width, height, color)?;
    Ok(jpeg)
}

fn encode_with_image_crate(
    samples: &[u8],
    width: u16,
    height: u16,
    color: JpegColor,
    quality: u8,
    icc_profile: Option<&[u8]>,
    exif: Option<&[u8]>,
) -> Result<Vec<u8>, EncodingError> {
    let color = match color {
        JpegColor::Gray => ExtendedColorType::L8,
        JpegColor::Rgb => ExtendedColorType::Rgb8,
    };
    let mut jpeg = Vec::new();
    let mut encoder = JpegEncoder::new_with_quality(&mut jpeg, quality);
    if let Some(exif) = exif {
        encoder.set_exif_metadata(exif.to_vec())?;
    }
    if let Some(icc_profile) = icc_profile {
        encoder.set_icc_profile(icc_profile.to_vec())?;
    }
    encoder.write_image(samples, width.into(), height.into(), color)?;
    Ok(jpeg)
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use image::ImageFormat;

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
        let source = picture(width, height);
        let (width, height) = (width as u16, height as u16);
        for quality in [30, 75, 89, 90, 95, 96, 100] {
            let (w, h) = (width.into(), height.into());
            let jpeg = encode_jpeg(&source, w, h, JpegColor::Rgb, quality, None, None).unwrap();
            let reference = encode_with_image_crate(
                &source,
                width,
                height,
                JpegColor::Rgb,
                quality,
                None,
                None,
            )
            .unwrap();
            let error = rms_error(&jpeg, &source);
            let reference_error = rms_error(&reference, &source);
            assert!(
                error <= reference_error * 1.02,
                "quality {quality}: error {error}, image crate {reference_error}"
            );
            // The fast encoder is only for x86-64, and not for the highest qualities.
            let fast = cfg!(target_arch = "x86_64") && quality <= 95;
            assert_eq!(jpeg != reference, fast, "quality {quality}");
        }
    }

    #[test]
    fn rejects_sides_a_jpeg_cannot_hold() {
        let samples = vec![0; 65_536];
        let error = encode_jpeg(&samples, 65_536, 1, JpegColor::Gray, 90, None, None).unwrap_err();
        assert!(error.to_string().contains("65536 x 1"), "{error}");
        assert!(encode_jpeg(&samples[1..], 65_535, 1, JpegColor::Gray, 90, None, None).is_ok());
    }
}
