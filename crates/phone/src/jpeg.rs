//! JPEG files of rendered photos.

use image::codecs::jpeg::JpegEncoder;
use image::{ExtendedColorType, ImageEncoder, ImageError};
use rohditor_core::icc_profile;
use rohditor_image::DisplayRgbImage;

/// Encode `image` with the ICC profile of its color space.
pub(crate) fn encode(image: &DisplayRgbImage<u8>, quality: u8) -> Result<Vec<u8>, ImageError> {
    let rows = image.data().chunks(image.row_stride());
    let pixels: Vec<u8> = rows
        .flat_map(|row| &row[..image.width() * 3])
        .copied()
        .collect();
    let mut jpeg = Vec::new();
    let mut encoder = JpegEncoder::new_with_quality(&mut jpeg, quality);
    encoder
        .set_icc_profile(icc_profile(image.color_space()))
        .map_err(ImageError::Unsupported)?;
    encoder.write_image(
        &pixels,
        image.width() as u32,
        image.height() as u32,
        ExtendedColorType::Rgb8,
    )?;
    Ok(jpeg)
}
