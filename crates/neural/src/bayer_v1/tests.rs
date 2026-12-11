//! Unit tests for `bayer_v1` packing, white-balance policies, gain matching,
//! and overlap ramp blending.

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use rohditor_image::{BayerPattern, LinearRgbSpace, MosaicImage};

use crate::manifest::{
    BayerContract, BayerEdgePad, BayerOrientation, OutputScale, WhiteBalanceNorm,
};
use crate::model::{ModelId, PACKAGE_CONTRACT_VERSION};
use crate::runner::{TileRunner, TileTensor};
use crate::{NeuralDemosaicContract, NeuralDemosaicer, NeuralError};

fn test_id() -> ModelId {
    ModelId {
        contract_version: PACKAGE_CONTRACT_VERSION,
        sha256: [11; 32],
    }
}

fn contract(tile_size: usize) -> BayerContract {
    BayerContract {
        tile_size,
        orientation: BayerOrientation::ForceRggb,
        edge_pad: BayerEdgePad::MirrorCropped,
        wb_norm: WhiteBalanceNorm::None,
        output_scale: OutputScale::Absolute,
    }
}

fn scene_mosaic(width: usize, height: usize, pattern: BayerPattern) -> MosaicImage<f32> {
    let mut state = 0x517c_c1b7_u32;
    let data = (0..height)
        .flat_map(|y| {
            (0..width).map(move |x| {
                state ^= state << 13;
                state ^= state >> 17;
                state ^= state << 5;
                let base =
                    0.15 + 0.45 * (x as f32 / width as f32) + 0.25 * (y as f32 / height as f32);
                let gain = [0.55, 0.95, 0.70][pattern.color_at(x, y).channel_index()];
                let noise = 0.01 * (state as f32 / u32::MAX as f32 - 0.5);
                (base * gain + noise).clamp(0.01, 0.99)
            })
        })
        .collect();
    MosaicImage::new(width, height, width, pattern, data).expect("mosaic")
}

/// Shift-invariant bilinear Bayer demosaicer with an arbitrary output scale
/// multiplier (to test `match_gain` including negative multipliers).
struct ScaledBilinear {
    scale: f32,
    orientation: BayerOrientation,
    pattern: BayerPattern,
}

impl TileRunner for ScaledBilinear {
    fn run_tile(&self, input: &TileTensor) -> Result<TileTensor, NeuralError> {
        let (half_w, half_h) = (input.width(), input.height());
        let (width, height) = (2 * half_w, 2 * half_h);
        let (x0, y0) = super::origin_for(self.pattern, self.orientation);
        let color_of = super::plane_color_indices(self.pattern, x0, y0);

        let mut sparse = vec![0.0_f32; 3 * width * height];
        for y in 0..height {
            for x in 0..width {
                let channel = (y % 2) * 2 + x % 2;
                sparse[color_of[channel] * width * height + y * width + x] =
                    input.plane(channel)[(y / 2) * half_w + x / 2];
            }
        }
        let rb = [[1.0, 2.0, 1.0], [2.0, 4.0, 2.0], [1.0, 2.0, 1.0]];
        let g = [[0.0, 1.0, 0.0], [1.0, 4.0, 1.0], [0.0, 1.0, 0.0]];
        let mut out = vec![0.0_f32; 3 * width * height];
        for (color, kernel) in [rb, g, rb].into_iter().enumerate() {
            let plane = &sparse[color * width * height..(color + 1) * width * height];
            for y in 0..height {
                for x in 0..width {
                    let mut sum = 0.0_f32;
                    for (ky, row) in kernel.iter().enumerate() {
                        for (kx, weight) in row.iter().enumerate() {
                            let sy = crate::layout::mirror(y as isize + ky as isize - 1, height);
                            let sx = crate::layout::mirror(x as isize + kx as isize - 1, width);
                            sum += weight / 4.0 * plane[sy * width + sx];
                        }
                    }
                    out[color * width * height + y * width + x] = sum * self.scale;
                }
            }
        }
        TileTensor::new(3, height, width, out)
    }
}

type RecordedTiles = Arc<Mutex<Vec<TileTensor>>>;

struct RecordingRunner {
    inputs: RecordedTiles,
    constant_rgb: [f32; 3],
}

impl RecordingRunner {
    fn new(constant_rgb: [f32; 3]) -> (Self, RecordedTiles) {
        let inputs = Arc::new(Mutex::new(Vec::new()));
        (
            Self {
                inputs: Arc::clone(&inputs),
                constant_rgb,
            },
            inputs,
        )
    }
}

impl TileRunner for RecordingRunner {
    fn run_tile(&self, input: &TileTensor) -> Result<TileTensor, NeuralError> {
        self.inputs.lock().expect("lock").push(input.clone());
        let (w, h) = (2 * input.width(), 2 * input.height());
        let plane = w * h;
        let mut out = Vec::with_capacity(3 * plane);
        for value in self.constant_rgb {
            out.extend(std::iter::repeat_n(value, plane));
        }
        TileTensor::new(3, h, w, out)
    }
}

#[test]
fn every_tile_receives_exact_fixed_shape_across_asymmetric_sizes() {
    let (recorder, inputs) = RecordingRunner::new([0.5, 0.5, 0.5]);
    let demosaicer =
        NeuralDemosaicer::with_bayer_contract(Box::new(recorder), test_id(), contract(64))
            .with_bayer_overlap(16)
            .expect("overlap");
    assert_eq!(
        demosaicer.contract(),
        NeuralDemosaicContract::BayerV1(contract(64))
    );

    for (w, h) in [(290, 195), (37, 21), (3, 5), (2, 2)] {
        inputs.lock().expect("lock").clear();
        let mosaic = scene_mosaic(w, h, BayerPattern::Grbg);
        let rgb = demosaicer
            .reconstruct(&mosaic, [1.0; 3], &|| false)
            .expect("reconstruct");
        assert_eq!((rgb.width(), rgb.height()), (w, h));
        assert_eq!(rgb.space(), LinearRgbSpace::CameraNative);

        let captured = inputs.lock().expect("lock");
        assert!(!captured.is_empty(), "{w}x{h}");
        for tile in captured.iter() {
            assert_eq!(tile.shape(), [1, 4, 64, 64], "{w}x{h}");
        }
    }
}

#[test]
fn force_rggb_and_native_orientations_preserve_channels_for_all_bayer_patterns() {
    let levels = [0.22_f32, 0.47, 0.79];
    for pattern in [
        BayerPattern::Rggb,
        BayerPattern::Grbg,
        BayerPattern::Gbrg,
        BayerPattern::Bggr,
    ] {
        let (w, h) = (39, 25);
        let data = (0..w * h)
            .map(|i| levels[pattern.color_at(i % w, i / w).channel_index()])
            .collect();
        let mosaic = MosaicImage::new(w, h, w, pattern, data).expect("mosaic");

        for orientation in [BayerOrientation::ForceRggb, BayerOrientation::Native] {
            let mut c = contract(64);
            c.orientation = orientation;
            let (recorder, inputs) = RecordingRunner::new([0.0, 0.0, 0.0]);
            let demosaicer =
                NeuralDemosaicer::with_bayer_contract(Box::new(recorder), test_id(), c)
                    .with_bayer_overlap(16)
                    .expect("overlap");
            demosaicer
                .reconstruct(&mosaic, [1.0; 3], &|| false)
                .expect("reconstruct");

            let captured = inputs.lock().expect("lock");
            let tile = &captured[0];
            let (x0, y0) = super::origin_for(pattern, orientation);
            let expected_colors = super::plane_color_indices(pattern, x0, y0);
            for (plane_idx, &color_idx) in expected_colors.iter().enumerate() {
                let expected = levels[color_idx];
                assert!(
                    tile.plane(plane_idx)
                        .iter()
                        .all(|&v| (v - expected).abs() < 1e-6),
                    "{pattern:?} {orientation:?} plane {plane_idx}"
                );
            }
            if orientation == BayerOrientation::ForceRggb {
                assert_eq!(expected_colors, [0, 1, 1, 2]);
            }

            // Flat field stays flat in CameraNative after bilinear demosaic.
            let bilinear = NeuralDemosaicer::with_bayer_contract(
                Box::new(ScaledBilinear {
                    scale: 1.0,
                    orientation,
                    pattern,
                }),
                test_id(),
                c,
            )
            .with_bayer_overlap(16)
            .expect("overlap");
            let rgb = bilinear
                .reconstruct(&mosaic, [1.0; 3], &|| false)
                .expect("bilinear");
            for pixel in rgb.data().as_chunks::<3>().0 {
                for (got, want) in pixel.iter().zip(levels) {
                    assert!(
                        (got - want).abs() < 1e-5,
                        "{pattern:?} {orientation:?}: {pixel:?} vs {levels:?}"
                    );
                }
            }
        }
    }
}

#[test]
fn mirror_cropped_differs_from_mirror_on_non_rggb_and_handles_tiny_frames() {
    // BGGR 5x5: x0 = 1, y0 = 1 -> MirrorCropped bounds [1, 5), Mirror bounds [0, 5).
    // At coordinate x = 0 (inside the left overlap), Mirror reads x=0, while
    // MirrorCropped reflects x=0 into [1, 5) -> 1 + mirror(-1, 4) = 2.
    let (w, h) = (5, 5);
    let data: Vec<f32> = (0..w * h).map(|i| (i as f32 + 1.0) / 30.0).collect();
    let mosaic = MosaicImage::new(w, h, w, BayerPattern::Bggr, data).expect("mosaic");

    let run = |edge_pad| {
        let mut c = contract(64);
        c.edge_pad = edge_pad;
        let (recorder, inputs) = RecordingRunner::new([0.0; 3]);
        NeuralDemosaicer::with_bayer_contract(Box::new(recorder), test_id(), c)
            .with_bayer_overlap(16)
            .expect("overlap")
            .reconstruct(&mosaic, [1.0; 3], &|| false)
            .expect("reconstruct");
        inputs.lock().expect("lock")[0].clone()
    };

    let cropped = run(BayerEdgePad::MirrorCropped);
    let full = run(BayerEdgePad::Mirror);
    assert_ne!(cropped.data(), full.data());

    // With base=(1,1) and sensor_o=32, sc0_origin = -31. Sensor x=0 is at
    // px = 15 (dc = 1 -> x = 0) and sensor y=1 is at py = 16 (dr = 0 -> y = 1).
    let idx = 16 * 64 + 15;
    assert!(
        (full.plane(1)[idx] - *mosaic.sample(0, 1)).abs() < 1e-6,
        "full Mirror should read x=0"
    );
    assert!(
        (cropped.plane(1)[idx] - *mosaic.sample(2, 1)).abs() < 1e-6,
        "MirrorCropped should reflect x=0 inside [1, 5) to x=2"
    );

    // Tiny frames across every Bayer pattern do not panic and cover every pixel.
    for (tw, th) in [(2, 2), (2, 5), (3, 2), (3, 3)] {
        for pattern in [
            BayerPattern::Rggb,
            BayerPattern::Grbg,
            BayerPattern::Gbrg,
            BayerPattern::Bggr,
        ] {
            let tiny = scene_mosaic(tw, th, pattern);
            for edge_pad in [BayerEdgePad::MirrorCropped, BayerEdgePad::Mirror] {
                let mut c = contract(64);
                c.edge_pad = edge_pad;
                let rgb = NeuralDemosaicer::with_bayer_contract(
                    Box::new(ScaledBilinear {
                        scale: 1.0,
                        orientation: BayerOrientation::ForceRggb,
                        pattern,
                    }),
                    test_id(),
                    c,
                )
                .with_bayer_overlap(16)
                .expect("overlap")
                .reconstruct(&tiny, [1.8, 1.0, 1.4], &|| false)
                .expect("tiny reconstruct");
                assert_eq!((rgb.width(), rgb.height()), (tw, th));
                assert!(rgb.data().iter().all(|v| v.is_finite()));
            }
        }
    }
}

#[test]
fn bayer_v1_clips_input_to_unit_interval() {
    let mosaic = MosaicImage::new(
        4,
        4,
        4,
        BayerPattern::Rggb,
        vec![
            -0.5, 1.5, -0.2, 2.0, 0.25, 0.5, 0.75, 1.25, -1.0, 0.0, 1.0, 3.0, 0.4, 0.6, 0.8, 0.9,
        ],
    )
    .expect("mosaic");
    let (recorder, inputs) = RecordingRunner::new([0.0; 3]);
    NeuralDemosaicer::with_bayer_contract(Box::new(recorder), test_id(), contract(64))
        .with_bayer_overlap(16)
        .expect("overlap")
        .reconstruct(&mosaic, [2.0, 1.0, 1.5], &|| false)
        .expect("reconstruct");

    let captured = inputs.lock().expect("lock");
    for &value in captured[0].data() {
        assert!((0.0..=1.0).contains(&value), "unclipped sample {value}");
    }
}

#[test]
fn white_balance_modes_apply_expected_gains_and_fallback() {
    let levels = [0.25_f32, 0.5, 0.4];
    let (w, h) = (16, 16);
    let data = (0..w * h)
        .map(|i| levels[BayerPattern::Rggb.color_at(i % w, i / w).channel_index()])
        .collect();
    let mosaic = MosaicImage::new(w, h, w, BayerPattern::Rggb, data).expect("mosaic");
    let as_shot = [2.0_f32, 1.0, 1.5];
    let daylight = [1.8_f32, 1.0, 2.2];

    let check_mode = |wb_norm, daylight_arg: Option<[f32; 3]>, expected_gains: [f32; 3]| {
        let mut c = contract(64);
        c.wb_norm = wb_norm;
        let (recorder, inputs) = RecordingRunner::new([0.0; 3]);
        let demosaicer = NeuralDemosaicer::with_bayer_contract(Box::new(recorder), test_id(), c)
            .with_bayer_overlap(16)
            .expect("overlap");
        assert_eq!(demosaicer.wb_norm(), wb_norm);
        demosaicer
            .reconstruct_with_daylight(&mosaic, as_shot, daylight_arg, &|| false)
            .expect("reconstruct");

        let captured = inputs.lock().expect("lock");
        let tile = &captured[0];
        assert!((tile.plane(0)[0] - levels[0] * expected_gains[0]).abs() < 1e-6);
        assert!((tile.plane(1)[0] - levels[1] * expected_gains[1]).abs() < 1e-6);
        assert!((tile.plane(3)[0] - levels[2] * expected_gains[2]).abs() < 1e-6);
    };

    check_mode(WhiteBalanceNorm::None, Some(daylight), [1.0, 1.0, 1.0]);
    check_mode(WhiteBalanceNorm::AsShot, Some(daylight), as_shot);
    check_mode(WhiteBalanceNorm::Daylight, Some(daylight), daylight);
    check_mode(WhiteBalanceNorm::Daylight, None, as_shot);
}

#[test]
fn match_gain_recovers_arbitrary_and_negative_scales_and_weights_rgb_equally() {
    // 1) Color-balanced check: on a green-heavy flat mosaic [R=0.1, G=0.8, B=0.1],
    //    the 3-color input mean is (0.1 + 0.8 + 0.1)/3 = 1/3, matching a model
    //    that emits [0.1, 0.8, 0.1] directly (whereas a naive 4-plane mean would
    //    compute (0.1 + 0.8 + 0.8 + 0.1)/4 = 0.45 and brighten the image by 1.35x).
    let green_levels = [0.1_f32, 0.8, 0.1];
    let (w, h) = (32, 32);
    let data = (0..w * h)
        .map(|i| green_levels[BayerPattern::Rggb.color_at(i % w, i / w).channel_index()])
        .collect();
    let green_mosaic = MosaicImage::new(w, h, w, BayerPattern::Rggb, data).expect("mosaic");

    let mut c = contract(64);
    c.output_scale = OutputScale::MatchGain;
    let (green_runner, _) = RecordingRunner::new(green_levels);
    let rgb_green = NeuralDemosaicer::with_bayer_contract(Box::new(green_runner), test_id(), c)
        .with_bayer_overlap(16)
        .expect("overlap")
        .reconstruct(&green_mosaic, [1.0; 3], &|| false)
        .expect("green reconstruct");
    for pixel in rgb_green.data().as_chunks::<3>().0 {
        for (got, want) in pixel.iter().zip(green_levels) {
            assert!((got - want).abs() < 1e-5, "{pixel:?} vs {green_levels:?}");
        }
    }

    // 2) Arbitrary positive (1e5) and negative (-42.0) model output scales match unit scale.
    let mosaic = scene_mosaic(150, 110, BayerPattern::Bggr);
    c.wb_norm = WhiteBalanceNorm::AsShot;
    let mut reference_contract = c;
    reference_contract.output_scale = OutputScale::Absolute;
    let expected = NeuralDemosaicer::with_bayer_contract(
        Box::new(ScaledBilinear {
            scale: 1.0,
            orientation: BayerOrientation::ForceRggb,
            pattern: BayerPattern::Bggr,
        }),
        test_id(),
        reference_contract,
    )
    .with_bayer_overlap(16)
    .expect("overlap")
    .reconstruct(&mosaic, [1.9, 1.0, 1.4], &|| false)
    .expect("reference");

    for scale in [1.0e5_f32, -42.0_f32] {
        let got = NeuralDemosaicer::with_bayer_contract(
            Box::new(ScaledBilinear {
                scale,
                orientation: BayerOrientation::ForceRggb,
                pattern: BayerPattern::Bggr,
            }),
            test_id(),
            c,
        )
        .with_bayer_overlap(16)
        .expect("overlap")
        .reconstruct(&mosaic, [1.9, 1.0, 1.4], &|| false)
        .expect("match_gain");

        let max_diff = got
            .data()
            .iter()
            .zip(expected.data())
            .map(|(a, b)| (a - b).abs())
            .fold(0.0_f32, f32::max);
        assert!(max_diff < 1e-3, "scale={scale}: max_diff={max_diff}");
    }

    // 3) All-zero input stays finite (all zero).
    let black = MosaicImage::new(16, 16, 16, BayerPattern::Rggb, vec![0.0; 256]).expect("black");
    let (black_runner, _) = RecordingRunner::new([0.0; 3]);
    let black_out = NeuralDemosaicer::with_bayer_contract(Box::new(black_runner), test_id(), c)
        .with_bayer_overlap(16)
        .expect("overlap")
        .reconstruct(&black, [1.0; 3], &|| false)
        .expect("black out");
    assert!(black_out.data().iter().all(|&v| v == 0.0));
}

#[test]
fn overlap_blending_forms_partition_of_unity_and_feathers_smoothly() {
    // Multi-tile grids including 3x3 (interior, H-seam, V-seam, 4-way corner)
    // and seam straddling the right/bottom boundary.
    for (w, h, tile, overlap) in [(195, 187, 64, 16), (130, 130, 128, 32), (129, 129, 128, 32)] {
        for pattern in [BayerPattern::Rggb, BayerPattern::Bggr] {
            let mosaic = scene_mosaic(w, h, pattern);
            let (unity_runner, _) = RecordingRunner::new([1.0, 1.0, 1.0]);
            let demosaicer = NeuralDemosaicer::with_bayer_contract(
                Box::new(unity_runner),
                test_id(),
                contract(tile),
            )
            .with_bayer_overlap(overlap)
            .expect("overlap");
            let rgb = demosaicer
                .reconstruct(&mosaic, [1.0; 3], &|| false)
                .expect("unity");
            for (idx, &v) in rgb.data().iter().enumerate() {
                assert!(
                    (v - 1.0).abs() < 1e-6,
                    "{w}x{h} {pattern:?} at sample {idx}: {v} != 1.0"
                );
            }
        }
    }

    // Adjacent tiles emitting different constants (0.2 vs 0.8) transition smoothly across the seam.
    struct AlternatingTiles(AtomicUsize);
    impl TileRunner for AlternatingTiles {
        fn run_tile(&self, input: &TileTensor) -> Result<TileTensor, NeuralError> {
            let idx = self.0.fetch_add(1, Ordering::SeqCst);
            let value = if idx == 0 { 0.2 } else { 0.8 };
            let (w, h) = (2 * input.width(), 2 * input.height());
            TileTensor::new(3, h, w, vec![value; 3 * w * h])
        }
    }
    let mosaic = scene_mosaic(100, 16, BayerPattern::Rggb);
    let demosaicer = NeuralDemosaicer::with_bayer_contract(
        Box::new(AlternatingTiles(AtomicUsize::new(0))),
        test_id(),
        contract(64),
    )
    .with_bayer_overlap(16)
    .expect("overlap");
    let rgb = demosaicer
        .reconstruct(&mosaic, [1.0; 3], &|| false)
        .expect("alternating");
    // Step = 64 - 32 = 32 packed -> 64 sensor px; seam is x in [32, 96).
    let row0: Vec<f32> = (0..100).map(|x| rgb.pixel(x, 0).expect("px")[0]).collect();
    assert!((row0[10] - 0.2).abs() < 1e-6);
    assert!((row0[98] - 0.8).abs() < 1e-6);
    for pair in row0[31..97].windows(2) {
        assert!(pair[1] >= pair[0], "non-monotonic seam: {pair:?}");
        assert!(
            (pair[1] - pair[0]) <= 0.02,
            "sharp jump across seam: {pair:?}"
        );
    }
}

#[test]
fn tiled_bayer_v1_bilinear_matches_single_large_tile_for_all_patterns() {
    for pattern in [
        BayerPattern::Rggb,
        BayerPattern::Grbg,
        BayerPattern::Gbrg,
        BayerPattern::Bggr,
    ] {
        let mosaic = scene_mosaic(153, 97, pattern);
        let run = |tile_size, overlap| {
            let mut c = contract(tile_size);
            c.wb_norm = WhiteBalanceNorm::AsShot;
            NeuralDemosaicer::with_bayer_contract(
                Box::new(ScaledBilinear {
                    scale: 1.0,
                    orientation: BayerOrientation::ForceRggb,
                    pattern,
                }),
                test_id(),
                c,
            )
            .with_bayer_overlap(overlap)
            .expect("overlap")
            .reconstruct(&mosaic, [2.0, 1.0, 1.6], &|| false)
            .expect("reconstruct")
        };

        let tiled = run(64, 16);
        let whole = run(512, 32);
        let max_diff = tiled
            .data()
            .iter()
            .zip(whole.data())
            .map(|(a, b)| (a - b).abs())
            .fold(0.0_f32, f32::max);
        // At `tx_s = 0` and `tx_s = sensor_t - 1`, `ScaledBilinear`'s own 3x3
        // mirror border sees the tile edge with ramp weight `0.5 / (2 * sensor_o)`.
        assert!(max_diff < 1e-4, "{pattern:?}: max_diff={max_diff}");
    }
}

#[test]
fn cancellation_bad_shapes_non_finite_and_invalid_tiling_are_rejected() {
    let mosaic = scene_mosaic(150, 150, BayerPattern::Rggb);

    // Cancellation stops before the next tile.
    let calls = Arc::new(AtomicUsize::new(0));
    struct CountingRunner(Arc<AtomicUsize>);
    impl TileRunner for CountingRunner {
        fn run_tile(&self, input: &TileTensor) -> Result<TileTensor, NeuralError> {
            self.0.fetch_add(1, Ordering::SeqCst);
            let (w, h) = (2 * input.width(), 2 * input.height());
            TileTensor::new(3, h, w, vec![0.5; 3 * w * h])
        }
    }
    let demosaicer = NeuralDemosaicer::with_bayer_contract(
        Box::new(CountingRunner(Arc::clone(&calls))),
        test_id(),
        contract(64),
    )
    .with_bayer_overlap(16)
    .expect("overlap");
    let err = demosaicer
        .reconstruct(&mosaic, [1.0; 3], &|| calls.load(Ordering::SeqCst) >= 2)
        .expect_err("cancelled");
    assert_eq!(err, NeuralError::Cancelled);
    assert_eq!(calls.load(Ordering::SeqCst), 2);

    // Non-finite output.
    struct NanRunner;
    impl TileRunner for NanRunner {
        fn run_tile(&self, input: &TileTensor) -> Result<TileTensor, NeuralError> {
            let (w, h) = (2 * input.width(), 2 * input.height());
            let mut data = vec![0.5; 3 * w * h];
            data[7] = f32::NAN;
            TileTensor::new(3, h, w, data)
        }
    }
    let err = NeuralDemosaicer::with_bayer_contract(Box::new(NanRunner), test_id(), contract(64))
        .with_bayer_overlap(16)
        .expect("overlap")
        .reconstruct(&mosaic, [1.0; 3], &|| false)
        .expect_err("nan");
    assert!(matches!(err, NeuralError::Runtime { .. }));

    // Unexpected output shape.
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
    let err = NeuralDemosaicer::with_bayer_contract(Box::new(WrongShape), test_id(), contract(64))
        .with_bayer_overlap(16)
        .expect("overlap")
        .reconstruct(&mosaic, [1.0; 3], &|| false)
        .expect_err("wrong shape");
    assert!(matches!(err, NeuralError::UnexpectedOutputShape { .. }));

    // Invalid overlap / tile sizes.
    let (r0, _) = RecordingRunner::new([0.5; 3]);
    assert!(matches!(
        NeuralDemosaicer::with_bayer_contract(Box::new(r0), test_id(), contract(64))
            .with_bayer_overlap(0),
        Err(NeuralError::InvalidInput { .. })
    ));
    let (r1, _) = RecordingRunner::new([0.5; 3]);
    assert!(matches!(
        NeuralDemosaicer::with_bayer_contract(Box::new(r1), test_id(), contract(64))
            .with_bayer_overlap(32),
        Err(NeuralError::InvalidInput { .. })
    ));
    let (r2, _) = RecordingRunner::new([0.5; 3]);
    assert!(matches!(
        super::reconstruct(
            &r2,
            &MosaicImage::new(1, 4, 1, BayerPattern::Rggb, vec![0.5; 4]).expect("tiny"),
            contract(64),
            16,
            [1.0; 3],
            None,
            &|| false,
        ),
        Err(NeuralError::InvalidInput { .. })
    ));
}
