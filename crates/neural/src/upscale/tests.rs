//! Unit tests for `Upscaler`: asymmetric 2x/4x tile stitching, mirror borders,
//! overlap trimming, output clamping, cancellation, and non-finite checks.

use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use rohditor_image::{DisplayColorSpace, DisplayRgbImage};

use super::*;
use crate::PACKAGE_CONTRACT_VERSION;

fn test_id() -> ModelId {
    ModelId {
        contract_version: PACKAGE_CONTRACT_VERSION,
        sha256: [0xAB; 32],
    }
}

/// Deterministic asymmetric sRGB image with optional padded `row_stride`.
fn test_image(width: usize, height: usize, row_stride: usize) -> DisplayRgbImage<f32> {
    let mut data = vec![99.0_f32; row_stride * height];
    for y in 0..height {
        for x in 0..width {
            let off = y * row_stride + x * 3;
            data[off] = ((x * 13 + y * 7) % 101) as f32 / 100.0;
            data[off + 1] = ((x * 5 + y * 19 + 17) % 101) as f32 / 100.0;
            data[off + 2] = ((x * 23 + y * 11 + 41) % 101) as f32 / 100.0;
        }
    }
    DisplayRgbImage::new(width, height, row_stride, DisplayColorSpace::SRGB, data)
        .expect("test image")
}

/// Nearest-neighbor upscaler by `scale`, matching pixel-for-pixel across tiles.
struct NearestRunner {
    scale: usize,
}

impl TileRunner for NearestRunner {
    fn run_tile(&self, input: &TileTensor) -> Result<TileTensor, NeuralError> {
        let (in_h, in_w) = (input.height(), input.width());
        let (out_h, out_w) = (in_h * self.scale, in_w * self.scale);
        let mut data = vec![0.0_f32; 3 * out_h * out_w];
        let out_plane = out_h * out_w;
        for c in 0..3 {
            let src = input.plane(c);
            let dst = &mut data[c * out_plane..(c + 1) * out_plane];
            for sy in 0..in_h {
                for sx in 0..in_w {
                    let v = src[sy * in_w + sx];
                    for dy in 0..self.scale {
                        for dx in 0..self.scale {
                            dst[(sy * self.scale + dy) * out_w + sx * self.scale + dx] = v;
                        }
                    }
                }
            }
        }
        TileTensor::new(3, out_h, out_w, data)
    }
}

/// Shift-invariant 3x3 cross blur followed by asymmetric sub-pixel upscaling (`scale`),
/// exercising receptive-field context across the tile overlap and interior seam accuracy.
struct ConvUpscaleRunner {
    scale: usize,
}

impl TileRunner for ConvUpscaleRunner {
    fn run_tile(&self, input: &TileTensor) -> Result<TileTensor, NeuralError> {
        let (in_h, in_w) = (input.height(), input.width());
        let (out_h, out_w) = (in_h * self.scale, in_w * self.scale);
        let mut data = vec![0.0_f32; 3 * out_h * out_w];
        let out_plane = out_h * out_w;
        for c in 0..3 {
            let src = input.plane(c);
            let dst = &mut data[c * out_plane..(c + 1) * out_plane];
            for sy in 0..in_h {
                let y0 = sy.saturating_sub(1);
                let y1 = (sy + 1).min(in_h - 1);
                for sx in 0..in_w {
                    let x0 = sx.saturating_sub(1);
                    let x1 = (sx + 1).min(in_w - 1);
                    let center = src[sy * in_w + sx];
                    let blurred = (4.0 * center
                        + src[y0 * in_w + sx]
                        + src[y1 * in_w + sx]
                        + src[sy * in_w + x0]
                        + src[sy * in_w + x1])
                        / 8.0;
                    for dy in 0..self.scale {
                        for dx in 0..self.scale {
                            let bias = 0.01 * ((dy * self.scale + dx) as f32) + 0.005 * (c as f32);
                            dst[(sy * self.scale + dy) * out_w + sx * self.scale + dx] =
                                (blurred + bias).clamp(0.0, 1.0);
                        }
                    }
                }
            }
        }
        TileTensor::new(3, out_h, out_w, data)
    }
}

#[test]
fn asymmetric_tiled_upscaling_matches_untiled_reference_for_2x_and_4x() {
    let image = test_image(113, 79, 113 * 3 + 5);

    for (factor, tile_size) in [(UpscaleFactor::X2, 64), (UpscaleFactor::X4, 48)] {
        let scale = factor.scale();
        // Compare against a single-tile pass whose core (`256 - 32 = 224`) covers the whole
        // image (`113×79`) at once while giving the outer border the same mirror context.
        let reference = Upscaler::new(
            Box::new(ConvUpscaleRunner { scale }),
            test_id(),
            factor,
            256,
        )
        .expect("whole upscaler")
        .with_overlap(16)
        .expect("overlap 16")
        .upscale(&image, &|| false)
        .expect("reference upscale");

        let tiled = Upscaler::new(
            Box::new(ConvUpscaleRunner { scale }),
            test_id(),
            factor,
            tile_size,
        )
        .expect("tiled upscaler")
        .with_overlap(16)
        .expect("overlap 16")
        .upscale(&image, &|| false)
        .expect("tiled upscale");

        assert_eq!(tiled.color_space(), DisplayColorSpace::SRGB);
        assert_eq!((tiled.width(), tiled.height()), (113 * scale, 79 * scale));
        assert_eq!(tiled.row_stride(), 113 * scale * 3);
        let max_diff = reference
            .data()
            .iter()
            .zip(tiled.data())
            .map(|(a, b)| (a - b).abs())
            .fold(0.0_f32, f32::max);
        assert!(
            max_diff < 1e-6,
            "{factor}: tiled vs whole diff = {max_diff}"
        );

        // Also verify exact pixel values with NearestRunner.
        let nearest = Upscaler::new(
            Box::new(NearestRunner { scale }),
            test_id(),
            factor,
            tile_size,
        )
        .expect("nearest upscaler")
        .upscale(&image, &|| false)
        .expect("nearest upscale");
        for y in 0..image.height() {
            for x in 0..image.width() {
                let src_px = image.pixel(x, y).expect("src px");
                for dy in 0..scale {
                    for dx in 0..scale {
                        let dst_px = nearest
                            .pixel(x * scale + dx, y * scale + dy)
                            .expect("dst px");
                        assert_eq!(dst_px, src_px, "{factor} at ({x}, {y}) + ({dx}, {dy})");
                    }
                }
            }
        }
    }
}

#[test]
fn tiny_and_single_row_column_images_mirror_safely() {
    for (width, height) in [(1, 1), (1, 5), (5, 1), (7, 3)] {
        let image = test_image(width, height, width * 3);
        for factor in [UpscaleFactor::X2, UpscaleFactor::X4] {
            let scale = factor.scale();
            let upscaled = Upscaler::new(Box::new(NearestRunner { scale }), test_id(), factor, 48)
                .expect("upscaler")
                .upscale(&image, &|| false)
                .expect("upscale tiny");
            assert_eq!(
                (upscaled.width(), upscaled.height()),
                (width * scale, height * scale)
            );
            for y in 0..height {
                for x in 0..width {
                    let src_px = image.pixel(x, y).expect("src");
                    assert_eq!(upscaled.pixel(x * scale, y * scale).expect("dst"), src_px);
                }
            }
        }
    }
}

#[test]
fn out_of_range_model_outputs_are_clamped_to_unit_interval() {
    struct OutOfRangeRunner;
    impl TileRunner for OutOfRangeRunner {
        fn run_tile(&self, input: &TileTensor) -> Result<TileTensor, NeuralError> {
            let (h, w) = (input.height() * 2, input.width() * 2);
            let mut data = vec![0.5_f32; 3 * h * w];
            let plane = h * w;
            data[0] = -0.25;
            data[plane] = 1.4;
            data[2 * plane] = 0.75;
            TileTensor::new(3, h, w, data)
        }
    }

    let image = test_image(5, 3, 15);
    let out = Upscaler::new(Box::new(OutOfRangeRunner), test_id(), UpscaleFactor::X2, 48)
        .expect("upscaler")
        .with_overlap(0)
        .expect("zero overlap")
        .upscale(&image, &|| false)
        .expect("upscale");
    assert_eq!(out.pixel(0, 0).expect("px"), &[0.0, 1.0, 0.75]);
}

#[test]
fn cancellation_non_finite_colorspace_shapes_and_tiling_are_checked() {
    // 100x80 with step = 64 - 32 = 32 -> 4x3 = 12 tiles.
    let image = test_image(100, 80, 300);

    // Cancellation stops before the next tile.
    let calls = Arc::new(AtomicUsize::new(0));
    struct CountingRunner(Arc<AtomicUsize>);
    impl TileRunner for CountingRunner {
        fn run_tile(&self, input: &TileTensor) -> Result<TileTensor, NeuralError> {
            self.0.fetch_add(1, Ordering::SeqCst);
            let (h, w) = (2 * input.height(), 2 * input.width());
            TileTensor::new(3, h, w, vec![0.5; 3 * h * w])
        }
    }
    let upscaler = Upscaler::new(
        Box::new(CountingRunner(Arc::clone(&calls))),
        test_id(),
        UpscaleFactor::X2,
        64,
    )
    .expect("upscaler");
    let err = upscaler
        .upscale(&image, &|| calls.load(Ordering::SeqCst) >= 2)
        .expect_err("cancelled");
    assert_eq!(err, NeuralError::Cancelled);
    assert_eq!(calls.load(Ordering::SeqCst), 2);

    // Non-finite model output (NaN and +/-Inf) rejected as Runtime.
    for bad_value in [f32::NAN, f32::INFINITY, f32::NEG_INFINITY] {
        struct BadValueRunner(f32);
        impl TileRunner for BadValueRunner {
            fn run_tile(&self, input: &TileTensor) -> Result<TileTensor, NeuralError> {
                let (h, w) = (2 * input.height(), 2 * input.width());
                let mut data = vec![0.5; 3 * h * w];
                data[13] = self.0;
                TileTensor::new(3, h, w, data)
            }
        }
        let err = Upscaler::new(
            Box::new(BadValueRunner(bad_value)),
            test_id(),
            UpscaleFactor::X2,
            64,
        )
        .expect("upscaler")
        .upscale(&image, &|| false)
        .expect_err("non-finite output");
        assert!(matches!(err, NeuralError::Runtime { .. }), "{err:?}");
    }

    // Non-finite input pixel rejected as InvalidInput.
    let mut bad_input = test_image(8, 6, 24);
    bad_input.data_mut()[7] = f32::NAN;
    let err = upscaler
        .upscale(&bad_input, &|| false)
        .expect_err("nan input");
    assert!(matches!(err, NeuralError::InvalidInput { .. }));

    // Non-sRGB Display P3 input rejected cleanly.
    let p3 = DisplayRgbImage::new(
        4,
        4,
        12,
        DisplayColorSpace::DISPLAY_P3,
        vec![0.5; 4 * 4 * 3],
    )
    .expect("p3 image");
    let err = upscaler.upscale(&p3, &|| false).expect_err("p3 rejected");
    assert!(matches!(err, NeuralError::InvalidInput { .. }));

    // Unexpected output shape rejected as UnexpectedOutputShape.
    struct WrongShape;
    impl TileRunner for WrongShape {
        fn run_tile(&self, input: &TileTensor) -> Result<TileTensor, NeuralError> {
            TileTensor::new(
                3,
                input.height(),
                input.width(),
                vec![0.0; 3 * input.height() * input.width()],
            )
        }
    }
    let err = Upscaler::new(Box::new(WrongShape), test_id(), UpscaleFactor::X4, 48)
        .expect("upscaler")
        .upscale(&test_image(8, 6, 24), &|| false)
        .expect_err("wrong shape");
    assert_eq!(
        err,
        NeuralError::UnexpectedOutputShape {
            expected: [3, 192, 192],
            actual: vec![1, 3, 48, 48],
        }
    );

    // Invalid tiling & overlap parameters rejected.
    assert!(matches!(
        Upscaler::new(
            Box::new(NearestRunner { scale: 2 }),
            test_id(),
            UpscaleFactor::X2,
            32
        ),
        Err(NeuralError::InvalidInput { .. })
    ));
    assert!(matches!(
        Upscaler::new(
            Box::new(NearestRunner { scale: 2 }),
            test_id(),
            UpscaleFactor::X2,
            50
        ),
        Err(NeuralError::InvalidInput { .. })
    ));
    assert!(matches!(
        Upscaler::new(
            Box::new(NearestRunner { scale: 2 }),
            test_id(),
            UpscaleFactor::X2,
            64
        )
        .expect("upscaler")
        .with_overlap(32),
        Err(NeuralError::InvalidInput { .. })
    ));
}
