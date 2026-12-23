//! The pixel data of a smart preview file: a lossy JPEG XL codestream. The crate documentation
//! explains the encoding.

use jxl::api::{
    Endianness, Event, JxlColorType, JxlDataFormat, JxlDecoder, JxlDecoderOptions, JxlOutputBuffer,
    JxlPixelFormat,
};
use rohditor_image::{CameraCalibration, LinearRgbImage, LinearRgbSpace, allocate_zeroed_f32};

use crate::{MAX_LONG_EDGE, SmartPreviewError};

const CHANNELS: usize = 3;

/// JPEG XL's quality setting (Butteraugli distance; 0 is lossless, 1 "visually lossless" when
/// nothing is edited afterwards). Measured in issue #595: at 0.3, shadows lifted by three stops
/// look like those of the lossless file.
#[cfg(feature = "encode")]
const DISTANCE: f32 = 0.3;

/// Moves shadows out of the range that JPEG XL treats as nearly black.
const EXPOSURE: f32 = 16.0;

/// Compress the visible samples of `image`; row padding is left out.
#[cfg(feature = "encode")]
pub(crate) fn compress(
    image: &LinearRgbImage<f32>,
    camera: &CameraCalibration,
) -> Result<Vec<u8>, SmartPreviewError> {
    use jpegxl_rs::encode::{ColorEncoding, encoder_builder};

    let factors = channel_factors(camera);
    let row_samples = image.width() * CHANNELS;
    let mut samples = allocate_zeroed_f32(row_samples * image.height())?;
    for (y, row) in samples.chunks_exact_mut(row_samples).enumerate() {
        row.copy_from_slice(&image.data()[y * image.row_stride()..][..row_samples]);
        scale(row, factors);
    }
    let failed = |reason: String| SmartPreviewError::Encode { reason };
    let mut encoder = encoder_builder()
        .quality(DISTANCE)
        .color_encoding(ColorEncoding::LinearSrgb)
        .build()
        .map_err(|error| failed(error.to_string()))?;
    // At most `MAX_LONG_EDGE` each.
    let (width, height) = (image.width() as u32, image.height() as u32);
    encoder
        .encode::<f32>(&samples, width, height)
        .map_err(|error| failed(error.to_string()))
}

/// Restore a tightly packed `width` x `height` image. The caller has checked the dimensions
/// against the limit; `codestream` must hold an image of exactly that size.
pub(crate) fn decompress(
    codestream: &[u8],
    width: usize,
    height: usize,
    camera: &CameraCalibration,
) -> Result<LinearRgbImage<f32>, SmartPreviewError> {
    let row_samples = width * CHANNELS;
    let mut options = JxlDecoderOptions::default();
    // The decoder counts padding too, so this only bounds memory; the size is compared below.
    options.sample_limit = Some(MAX_LONG_EDGE * MAX_LONG_EDGE * 4);
    let mut decoder = JxlDecoder::new(options);
    let mut input = codestream;

    expect_event(decoder.process(&mut input, None, None), Event::BasicInfo)?;
    let info = decoder.basic_info();
    if !info.is_some_and(|info| info.size == (width, height) && info.extra_channels.is_empty()) {
        return Err(damaged("the pixel data has other dimensions"));
    }
    decoder
        .set_pixel_format(JxlPixelFormat {
            color_type: JxlColorType::Rgb,
            color_data_format: Some(JxlDataFormat::F32 {
                endianness: Endianness::native(),
            }),
            extra_channel_format: Vec::new(),
        })
        .map_err(|error| damaged(&error.to_string()))?;
    expect_event(decoder.process(&mut input, None, None), Event::FrameHeader)?;

    let mut data = allocate_zeroed_f32(row_samples * height)?;
    let bytes = bytemuck::cast_slice_mut(&mut data);
    let output = JxlOutputBuffer::new(bytes, height, row_samples * size_of::<f32>());
    expect_event(
        decoder.process(&mut input, Some(&mut [output]), None),
        Event::FrameComplete {
            has_more_frames: false,
        },
    )?;

    scale(&mut data, channel_factors(camera).map(f32::recip));
    Ok(LinearRgbImage::new(
        width,
        height,
        row_samples,
        LinearRgbSpace::CameraNative,
        data,
    )?)
}

/// What each channel is multiplied by before compression: [`EXPOSURE`] and the as-shot white
/// balance gain relative to green. Part of the file format.
fn channel_factors(camera: &CameraCalibration) -> [f32; CHANNELS] {
    let [red, green, blue, _] = camera.as_shot_white_balance;
    [red, green, blue].map(|gain| match (gain, green) {
        // A damaged white balance must not make samples vanish or overflow.
        (Some(gain), Some(green)) if gain > 0.0 && green > 0.0 => {
            EXPOSURE * (gain / green).clamp(1.0 / 16.0, 16.0)
        }
        _ => EXPOSURE,
    })
}

fn scale(samples: &mut [f32], factors: [f32; CHANNELS]) {
    for pixel in samples.as_chunks_mut::<CHANNELS>().0 {
        for (sample, factor) in pixel.iter_mut().zip(factors) {
            *sample *= factor;
        }
    }
}

fn expect_event(
    event: jxl::error::Result<Event>,
    expected: Event,
) -> Result<(), SmartPreviewError> {
    match event {
        Ok(event) if event == expected => Ok(()),
        Ok(_) => Err(damaged(
            "the pixel data ends early or has more than one frame",
        )),
        Err(error) => Err(damaged(&error.to_string())),
    }
}

fn damaged(reason: &str) -> SmartPreviewError {
    SmartPreviewError::Damaged {
        reason: format!("pixel data: {reason}"),
    }
}

#[cfg(all(test, feature = "encode"))]
mod tests {
    use rohditor_image::{LinearRgbImage, LinearRgbSpace};

    use super::{CHANNELS, compress, decompress};
    use crate::test_support::{metadata, synthetic_photo};

    /// `image` after a round trip through the codec, with the test camera's white balance.
    fn round_trip(image: &LinearRgbImage<f32>) -> LinearRgbImage<f32> {
        let camera = metadata().camera;
        let compressed = compress(image, &camera).unwrap();
        decompress(&compressed, image.width(), image.height(), &camera).unwrap()
    }

    /// A 128x64 photo with two flat halves.
    fn halves(left: [f32; 3], right: [f32; 3]) -> LinearRgbImage<f32> {
        let data = (0..128 * 64)
            .flat_map(|index| if index % 128 < 64 { left } else { right })
            .collect();
        LinearRgbImage::new(128, 64, 128 * 3, LinearRgbSpace::CameraNative, data).unwrap()
    }

    #[test]
    fn colors_survive_from_deep_shadows_to_above_white() {
        // Neither neutral nor equal, so that swapped channels, sides or gains show.
        let color = [0.3_f32, 0.8, 0.45];
        for stops in [1, 0, -4, -8] {
            let factor = (stops as f32).exp2();
            let (left, right) = (color.map(|v| v * factor), color.map(|v| v * factor * 0.5));
            let restored = round_trip(&halves(left, right));
            for (x, expected) in [(20, left), (108, right)] {
                let pixel = restored.pixel(x, 30).unwrap();
                for (value, expected) in pixel.iter().zip(expected) {
                    let error = (value / expected - 1.0).abs();
                    assert!(error < 0.03, "{stops} stops, x {x}: {pixel:?}");
                }
            }
        }
    }

    #[test]
    fn a_dark_gradient_does_not_band() {
        // From 2^-9 to 2^-7 of white: about three stops below middle gray after a lift by three.
        let (width, height) = (512, 64);
        let level = |x: usize| (-9.0 + 2.0 * x as f32 / width as f32).exp2();
        let data = (0..width * height)
            .flat_map(|index| [level(index % width); CHANNELS])
            .collect();
        let row = width * CHANNELS;
        let image =
            LinearRgbImage::new(width, height, row, LinearRgbSpace::CameraNative, data).unwrap();

        let restored = round_trip(&image);

        for x in 0..width {
            let green = restored.pixel(x, 32).unwrap()[1];
            assert!((green / level(x) - 1.0).abs() < 0.02, "x {x}: {green}");
        }
    }

    #[test]
    fn row_padding_is_dropped() {
        let image = synthetic_photo(40, 24);
        let row = 40 * CHANNELS;
        let padded = (image.data().chunks(row))
            .flat_map(|row| row.iter().copied().chain([9.0, 9.0]))
            .collect();
        let padded =
            LinearRgbImage::new(40, 24, row + 2, LinearRgbSpace::CameraNative, padded).unwrap();
        assert_eq!(round_trip(&padded), round_trip(&image));
    }

    #[test]
    fn a_codestream_of_another_size_is_rejected() {
        let camera = metadata().camera;
        let compressed = compress(&synthetic_photo(5, 3), &camera).unwrap();
        assert!(decompress(&compressed, 5, 3, &camera).is_ok());
        for (width, height) in [(5, 2), (5, 4), (3, 5)] {
            assert!(decompress(&compressed, width, height, &camera).is_err());
        }
        assert!(decompress(&compressed[..compressed.len() / 2], 5, 3, &camera).is_err());
    }
}
