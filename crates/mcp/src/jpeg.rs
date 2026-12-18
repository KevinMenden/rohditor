//! Previews as the JPEGs the agent receives.

use image::codecs::jpeg::JpegEncoder;
use image::imageops::FilterType;
use image::{ExtendedColorType, RgbImage};
use rohditor_image::{DisplayRgbImage, ImageError};

/// JPEG quality of previews: small enough for an agent's context, without visible blocks.
const PREVIEW_JPEG_QUALITY: u8 = 85;

/// Encode an sRGB8 image as a JPEG.
pub fn encode_jpeg(image: &DisplayRgbImage<u8>) -> Result<Vec<u8>, image::ImageError> {
    let mut bytes = Vec::new();
    let mut encoder = JpegEncoder::new_with_quality(&mut bytes, PREVIEW_JPEG_QUALITY);
    encoder.encode(
        &packed_rows(image),
        u32::try_from(image.width()).unwrap_or(u32::MAX),
        u32::try_from(image.height()).unwrap_or(u32::MAX),
        ExtendedColorType::Rgb8,
    )?;
    Ok(bytes)
}

/// The image reduced to at most `max_long_edge` pixels on its long edge, keeping its aspect.
/// An image that already fits is returned as it is.
pub fn fit_long_edge(
    image: DisplayRgbImage<u8>,
    max_long_edge: usize,
) -> Result<DisplayRgbImage<u8>, ImageError> {
    let (width, height) = (image.width(), image.height());
    let long_edge = width.max(height);
    if long_edge <= max_long_edge {
        return Ok(image);
    }
    let invalid = |reason: &str| ImageError::InvalidDimensions {
        width,
        height,
        row_stride: image.row_stride(),
        reason: reason.to_owned(),
    };
    let source_width = u32::try_from(width).map_err(|_| invalid("too wide to scale"))?;
    let source_height = u32::try_from(height).map_err(|_| invalid("too tall to scale"))?;
    // Below one, so every target is at most its source length and fits in `u32`.
    let scale = max_long_edge as f64 / long_edge as f64;
    let target = |length: u32| ((f64::from(length) * scale).round() as u32).max(1);
    let (target_width, target_height) = (target(source_width), target(source_height));
    let color_space = image.color_space();
    let packed = RgbImage::from_raw(source_width, source_height, packed_rows(&image))
        .ok_or_else(|| invalid("the samples do not fill the image"))?;
    let reduced =
        image::imageops::resize(&packed, target_width, target_height, FilterType::Triangle);
    let (width, height) = (reduced.width() as usize, reduced.height() as usize);
    DisplayRgbImage::new(width, height, width * 3, color_space, reduced.into_raw())
}

/// The samples without row padding.
fn packed_rows(image: &DisplayRgbImage<u8>) -> Vec<u8> {
    let row_bytes = image.width() * 3;
    if image.row_stride() == row_bytes {
        return image.data()[..row_bytes * image.height()].to_vec();
    }
    image
        .data()
        .chunks(image.row_stride())
        .take(image.height())
        .flat_map(|row| &row[..row_bytes])
        .copied()
        .collect()
}

/// A patterned sRGB image, for tests.
#[cfg(test)]
pub(crate) fn test_image(width: usize, height: usize) -> DisplayRgbImage<u8> {
    use rohditor_image::DisplayColorSpace;
    let data = (0..width * height * 3)
        .map(|index| (index % 251) as u8)
        .collect();
    DisplayRgbImage::new(width, height, width * 3, DisplayColorSpace::SRGB, data)
        .expect("valid test image")
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use rohditor_image::DisplayColorSpace;

    use super::*;

    #[test]
    fn a_preview_decodes_to_its_size() {
        let bytes = encode_jpeg(&test_image(7, 3)).unwrap();
        let decoded = image::load_from_memory(&bytes).unwrap();
        assert_eq!((decoded.width(), decoded.height()), (7, 3));
    }

    #[test]
    fn padded_rows_are_encoded_without_their_padding() {
        let mut data = vec![0_u8; 2 * 8];
        data[..6].copy_from_slice(&[255; 6]);
        let image = DisplayRgbImage::new(2, 2, 8, DisplayColorSpace::SRGB, data).unwrap();
        assert_eq!(
            packed_rows(&image),
            [255, 255, 255, 255, 255, 255, 0, 0, 0, 0, 0, 0]
        );
    }

    #[test]
    fn large_images_shrink_to_the_long_edge_and_keep_their_aspect() {
        let reduced = fit_long_edge(test_image(400, 100), 200).unwrap();
        assert_eq!((reduced.width(), reduced.height()), (200, 50));
        let portrait = fit_long_edge(test_image(30, 90), 45).unwrap();
        assert_eq!((portrait.width(), portrait.height()), (15, 45));
        let small = fit_long_edge(test_image(40, 10), 200).unwrap();
        assert_eq!((small.width(), small.height()), (40, 10));
    }
}
