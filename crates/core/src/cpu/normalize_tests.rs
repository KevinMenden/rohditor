//! Tests for mosaic normalization and camera-native demosaic.

use std::sync::Arc;

use rohditor_demosaic::{DemosaicAlgorithm, demosaic};
use rohditor_image::{
    BayerPattern, CameraColorMatrix, CfaColor, MosaicImage, Orientation, WhiteBalanceGains,
};
use rohditor_raw::{
    CaptureMetadata, CfaPattern, ImageRect, LevelPattern, PhotometricInterpretation, RawFileInfo,
    RawFrame,
};

use super::normalize::{normalize_raw, normalize_raw_preview};
use crate::RawCropPolicy;

pub(super) fn test_info(width: usize, height: usize, pattern: &str) -> RawFileInfo {
    RawFileInfo {
        format: "synthetic".to_owned(),
        make: "Rohditor".to_owned(),
        model: "Fixture".to_owned(),
        clean_make: "Rohditor".to_owned(),
        clean_model: "Fixture".to_owned(),
        source_size_bytes: 0,
        source_identity: None,
        width,
        height,
        components_per_pixel: 1,
        source_bits_per_sample: Some(16),
        decoded_bits_per_sample: 16,
        compression: None,
        active_area: Some(ImageRect {
            x: 0,
            y: 0,
            width,
            height,
        }),
        crop_area: None,
        photometric_interpretation: PhotometricInterpretation::Cfa {
            pattern: CfaPattern {
                name: pattern.to_owned(),
                width: 2,
                height: 2,
            },
        },
        black_levels: LevelPattern {
            values: vec![0.0],
            repeat_width: 1,
            repeat_height: 1,
            components_per_pixel: 1,
        },
        white_levels: vec![100.0],
        as_shot_white_balance: [Some(1.0), Some(1.0), Some(1.0), None],
        xyz_to_camera: [[0.0; 3]; 4],
        color_matrices: vec![CameraColorMatrix {
            illuminant: "D65".to_owned(),
            values: vec![1.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 1.0],
            origin: rohditor_image::CameraMatrixOrigin::DecoderDatabase,
        }],
        orientation: Orientation::Normal,
        capture: CaptureMetadata::default(),
        embedded_preview: None,
        embedded_lens_correction: None,
        baseline_exposure: None,
    }
}

#[test]
fn normalization_uses_sensor_phase_levels_and_preserves_highlights() {
    let mut info = test_info(4, 4, "RGGB");
    info.crop_area = Some(ImageRect {
        x: 1,
        y: 1,
        width: 2,
        height: 2,
    });
    info.black_levels = LevelPattern {
        values: vec![0.0, 10.0, 20.0, 30.0],
        repeat_width: 2,
        repeat_height: 2,
        components_per_pixel: 1,
    };
    info.white_levels = vec![100.0, 110.0, 120.0, 130.0];
    let mut samples = vec![0_u16; 16];
    for y in 0..4 {
        for x in 0..4 {
            let index = (y & 1) * 2 + (x & 1);
            samples[y * 4 + x] = [50, 60, 70, 80][index];
        }
    }
    samples[5] = 160;
    let frame = RawFrame {
        info,
        row_stride: 4,
        mosaic: Arc::from(samples),
    };

    let normalized = normalize_raw(&frame, RawCropPolicy::Recommended).expect("valid fixture");
    assert_eq!((normalized.width(), normalized.height()), (2, 2));
    assert_eq!(normalized.pattern(), BayerPattern::Bggr);
    assert_eq!(normalized.get(0, 0), Some(&1.3));
    assert_eq!(normalized.get(1, 0), Some(&0.5));
    assert_eq!(normalized.get(0, 1), Some(&0.5));
    assert_eq!(normalized.get(1, 1), Some(&0.5));

    let active = normalize_raw(&frame, RawCropPolicy::ActiveArea).expect("valid active area");
    assert_eq!((active.width(), active.height()), (4, 4));
    assert_eq!(active.pattern(), BayerPattern::Rggb);
}

#[test]
fn normalization_supports_per_color_white_levels() {
    let mut info = test_info(2, 2, "RGGB");
    info.black_levels.values = vec![10.0];
    info.white_levels = vec![110.0, 210.0, 410.0];
    let frame = RawFrame {
        info,
        row_stride: 2,
        mosaic: Arc::from(vec![60, 110, 110, 210]),
    };
    let normalized = normalize_raw(&frame, RawCropPolicy::ActiveArea).expect("valid levels");
    assert_eq!(normalized.data(), [0.5; 4]);
}

#[test]
fn preview_normalization_limits_long_edge_and_preserves_cfa_phase() {
    let width = 12;
    let height = 8;
    let info = test_info(width, height, "RGGB");
    let pattern = BayerPattern::Rggb;
    let samples = (0..height)
        .flat_map(|y| {
            (0..width).map(move |x| match pattern.color_at(x, y) {
                CfaColor::Red => 20,
                CfaColor::Green => 40,
                CfaColor::Blue => 80,
            })
        })
        .collect::<Vec<_>>();
    let frame = RawFrame {
        info,
        row_stride: width,
        mosaic: Arc::from(samples),
    };

    let preview =
        normalize_raw_preview(&frame, RawCropPolicy::ActiveArea, 6).expect("valid scaled preview");
    assert_eq!((preview.width(), preview.height()), (6, 4));
    assert_eq!(preview.pattern(), pattern);
    for y in 0..preview.height() {
        for x in 0..preview.width() {
            let expected = match pattern.color_at(x, y) {
                CfaColor::Red => 0.2,
                CfaColor::Green => 0.4,
                CfaColor::Blue => 0.8,
            };
            assert_eq!(preview.get(x, y), Some(&expected));
        }
    }
}

#[test]
fn preview_normalization_rejects_an_unusable_target() {
    let frame = RawFrame {
        info: test_info(4, 4, "RGGB"),
        row_stride: 4,
        mosaic: Arc::from(vec![50; 16]),
    };

    let error = normalize_raw_preview(&frame, RawCropPolicy::ActiveArea, 1)
        .expect_err("one-pixel preview target must fail");
    assert!(error.to_string().contains("at least 2 pixels"));
}

#[test]
fn preview_normalization_rejects_a_one_pixel_crop_without_panicking() {
    let frame = RawFrame {
        info: test_info(1, 4, "RGGB"),
        row_stride: 1,
        mosaic: Arc::from(vec![50; 4]),
    };

    let error = normalize_raw_preview(&frame, RawCropPolicy::ActiveArea, 2_560)
        .expect_err("one-pixel crop must fail");
    assert!(error.to_string().contains("at least 2x2"));
}

#[test]
fn bilinear_demosaic_reconstructs_constant_rgb_at_every_border() {
    for pattern in [
        BayerPattern::Rggb,
        BayerPattern::Bggr,
        BayerPattern::Grbg,
        BayerPattern::Gbrg,
    ] {
        let data = (0..16)
            .map(|index| {
                let x = index % 4;
                let y = index / 4;
                match pattern.color_at(x, y) {
                    CfaColor::Red => 0.2,
                    CfaColor::Green => 0.4,
                    CfaColor::Blue => 0.8,
                }
            })
            .collect();
        let mosaic = MosaicImage::new(4, 4, 4, pattern, data).expect("valid fixture");
        let rgb = demosaic(
            &mosaic,
            WhiteBalanceGains::identity(),
            DemosaicAlgorithm::Bilinear,
        )
        .expect("demosaic succeeds");
        for pixel in rgb.data().as_chunks::<3>().0 {
            assert_eq!(*pixel, [0.2, 0.4, 0.8]);
        }
    }
}

#[test]
fn demosaic_is_camera_native_and_does_not_apply_white_balance() {
    let mosaic =
        MosaicImage::new(2, 2, 2, BayerPattern::Rggb, vec![0.5; 4]).expect("valid fixture");
    let rgb = demosaic(
        &mosaic,
        WhiteBalanceGains {
            red: 3.0,
            green: 1.0,
            blue: 2.0,
        },
        DemosaicAlgorithm::Bilinear,
    )
    .expect("demosaic succeeds");
    assert_eq!(rgb.pixel(0, 0), Some(&[0.5, 0.5, 0.5][..]));
}
