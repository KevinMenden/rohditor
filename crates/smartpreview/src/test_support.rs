//! Shared test data.

use rohditor_image::{
    CameraCalibration, CameraColorMatrix, CameraMatrixOrigin, LinearRgbImage, LinearRgbSpace,
    Orientation,
};

use crate::SmartPreviewMetadata;

/// Metadata in which no two fields of the same type are equal.
pub(crate) fn metadata() -> SmartPreviewMetadata {
    SmartPreviewMetadata {
        camera: CameraCalibration {
            make: "SONY".to_owned(),
            model: "ILCE-6400".to_owned(),
            clean_make: "Sony".to_owned(),
            clean_model: "A6400".to_owned(),
            as_shot_white_balance: [Some(2.539_062_5), Some(1.0), Some(1.617_187_5), None],
            xyz_to_camera: [
                [0.7657, -0.2847, -0.0607],
                [-0.4083, 1.1966, 0.2389],
                [-0.0684, 0.1418, 0.5844],
                [0.0, 0.1, 0.2],
            ],
            color_matrices: vec![CameraColorMatrix {
                illuminant: "D65".to_owned(),
                values: vec![0.1, 0.2, 0.3, 0.4, 0.5, 0.6, 0.7, 0.8, 0.9],
                origin: CameraMatrixOrigin::EmbeddedDng,
            }],
            baseline_exposure: None,
        },
        source_orientation: Orientation::Rotate90,
        source_width: 6000,
        source_height: 4000,
        camera_profile_key: "automatic/v2".to_owned(),
        demosaic: "amaze".to_owned(),
        upstream_hash: std::array::from_fn(|index| index as u8 * 7),
        starting_chroma: Some(0.35),
    }
}

/// A stand-in for a reduced photo: smooth gradients over ten stops, some hard edges, and noise
/// that grows with the square root of the signal like a sensor's. Always the same pixels.
pub(crate) fn synthetic_photo(width: usize, height: usize) -> LinearRgbImage<f32> {
    let mut state = 0x2545_f491_u32;
    let mut noise = || {
        // xorshift32, mapped to -1.0..1.0.
        state ^= state << 13;
        state ^= state >> 17;
        state ^= state << 5;
        state as f32 / u32::MAX as f32 * 2.0 - 1.0
    };
    let mut data = Vec::with_capacity(width * height * 3);
    for y in 0..height {
        for x in 0..width {
            let (u, v) = (x as f32 / width as f32, y as f32 / height as f32);
            let edge = if (x / 97 + y / 61) % 2 == 0 { 1.0 } else { 0.6 };
            for gain in [0.45_f32, 1.0, 0.65] {
                let signal = gain * edge * (-10.0 * u * v).exp2();
                data.push(signal + noise() * (2.0e-5 * signal + 1.0e-8).sqrt());
            }
        }
    }
    LinearRgbImage::new(width, height, width * 3, LinearRgbSpace::CameraNative, data).unwrap()
}
