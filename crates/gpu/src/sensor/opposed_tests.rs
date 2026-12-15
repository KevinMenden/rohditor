//! Parity of the GPU Opposed port with `rohditor_highlight::reconstruct_opposed`.

use std::sync::Arc;

use rohditor_core::{
    CancellationToken, HighlightDiagnostics, HighlightExecution, RawCropPolicy, RenderOptions,
    SensorDevelopmentDescription, normalize_raw,
};
use rohditor_edit::{EditRecipe, HighlightMethod};
use rohditor_image::Orientation;
use rohditor_raw::{CfaPattern, PhotometricInterpretation, RawFrame};

use super::highlight::readback_for_qualification;
use super::normalize::readback_for_qualification as readback_normalized;
use super::tests::processor;
use crate::GpuPreviewError;
use crate::test_support::Comparison;
use crate::test_support::tolerances::OPPOSED;
const WIDTH: usize = 45;
const HEIGHT: usize = 35;
const WHITE: f32 = 4095.0;

/// Deterministic texture in `[0.95, 1.05)` so no two cells tie.
fn texture(x: usize, y: usize) -> f32 {
    let hash = (x.wrapping_mul(73_856_093) ^ y.wrapping_mul(19_349_663)) % 1000;
    0.95 + hash as f32 / 10_000.0
}

/// Linear red, green, blue of the scene at a photosite, before clipping.
/// Each blob covers a different branch of the estimator.
fn scene(x: usize, y: usize) -> [f32; 3] {
    let distance = |cx: f32, cy: f32| ((x as f32 - cx).powi(2) + (y as f32 - cy).powi(2)).sqrt();
    // Red and green clip, blue alone supports (one-channel reference).
    let warm = distance(12.0, 12.0);
    if warm < 5.0 {
        return [1.2, 1.1, 0.6];
    }
    if warm < 8.0 {
        return [0.93, 0.9, 0.3];
    }
    // Green clips, red and blue support (two-channel reference and ratio).
    let green = distance(33.0, 10.0);
    if green < 4.0 {
        return [0.7, 1.3, 0.65];
    }
    if green < 7.0 {
        return [0.4, 0.93, 0.35];
    }
    // Fully blown core (no support) inside a partly clipped ring.
    let blown = distance(22.0, 26.0);
    if blown < 3.0 {
        return [1.5, 1.5, 1.5];
    }
    if blown < 5.0 {
        return [1.1, 1.05, 0.7];
    }
    if blown < 8.0 {
        return [0.93, 0.9, 0.4];
    }
    // Hot red sites in a patch whose red is too dark to be evidence: they
    // have support but no correction, so they fall back.
    let patch = distance(40.0, 30.0);
    if patch < 1.5 {
        return [2.0, 0.45, 0.35];
    }
    if patch < 9.0 {
        return [0.05, 0.45, 0.35];
    }
    [0.3, 0.45, 0.25]
}

fn opposed_frame(pattern: &str) -> RawFrame {
    let mut frame = crate::preview::test_support::synthetic_frame(Orientation::Normal);
    frame.info.width = WIDTH;
    frame.info.height = HEIGHT;
    frame.info.white_levels = vec![WHITE];
    frame.info.as_shot_white_balance = [Some(2.0), Some(1.0), Some(1.5), None];
    frame.info.photometric_interpretation = PhotometricInterpretation::Cfa {
        pattern: CfaPattern {
            name: pattern.to_owned(),
            width: 2,
            height: 2,
        },
    };
    let bayer = match pattern {
        "RGGB" => rohditor_image::BayerPattern::Rggb,
        "BGGR" => rohditor_image::BayerPattern::Bggr,
        "GRBG" => rohditor_image::BayerPattern::Grbg,
        _ => rohditor_image::BayerPattern::Gbrg,
    };
    let mosaic = (0..HEIGHT)
        .flat_map(|y| (0..WIDTH).map(move |x| (x, y)))
        .map(|(x, y)| {
            let channel = bayer.color_at(x, y).channel_index();
            let value = scene(x, y)[channel] * texture(x, y);
            (value * WHITE).round().min(WHITE) as u16
        })
        .collect::<Vec<_>>();
    frame.row_stride = WIDTH;
    frame.mosaic = Arc::from(mosaic);
    frame
}

fn opposed_description(frame: &RawFrame) -> SensorDevelopmentDescription {
    let mut recipe = EditRecipe::default();
    recipe.raw.highlights.method = HighlightMethod::Opposed;
    SensorDevelopmentDescription::from_frame(
        frame,
        &recipe,
        RenderOptions {
            raw_crop_policy: RawCropPolicy::Recommended,
            ..RenderOptions::default()
        },
    )
    .expect("Opposed sensor description")
}

#[test]
#[ignore = "requires a GPU adapter; software validates structure and numerical parity only"]
fn opposed_matches_cpu_reconstruction_and_diagnostics() {
    let _guard = crate::preview::test_support::gpu_test_guard();
    let mut gpu = processor();
    let cancellation = CancellationToken::new();
    // An odd tile edge splits Bayer cells across tiles, so the cell pass and
    // the local search must read neighbours from other array layers.
    for edge in [7, 16, u32::MAX] {
        gpu.force_maximum_tile_edge(edge);
        for pattern in ["RGGB", "BGGR", "GRBG", "GBRG"] {
            let frame = opposed_frame(pattern);
            let description = opposed_description(&frame);
            let HighlightExecution::Opposed(options) = description.highlight_execution() else {
                panic!("Opposed recipe must resolve Opposed execution");
            };
            let reference = normalize_raw(&frame, RawCropPolicy::Recommended)
                .expect("CPU reference normalization");
            let expected = rohditor_highlight::reconstruct_opposed(reference, options)
                .expect("CPU Opposed reference");
            // The fixture must exercise every branch.
            let stats = expected.stats;
            assert!(stats.changed_sites > 0, "{pattern}: {stats:?}");
            assert!(stats.fully_unsupported_sites > 0, "{pattern}: {stats:?}");
            assert!(
                stats.fallback_sites > stats.fully_unsupported_sites,
                "{pattern}: {stats:?}"
            );
            assert!(stats.neutralised_sites > 0, "{pattern}: {stats:?}");

            let (normalized, _) = gpu
                .normalize(
                    &frame,
                    description.normalization().expect("mosaic sensor"),
                    &cancellation,
                )
                .expect("GPU normalization");
            let (highlighted, diagnostics, metrics) = gpu
                .apply_highlight(normalized, &description, &cancellation)
                .expect("GPU Opposed highlight");
            assert!(highlighted.matches_description(&description));
            assert_eq!(highlighted.dimensions(), (WIDTH, HEIGHT));
            assert_eq!(
                diagnostics,
                HighlightDiagnostics::Opposed(stats),
                "{pattern}, tile edge {edge}"
            );
            assert_eq!(metrics.resident_gpu_bytes, highlighted.estimated_bytes());
            // Counters twice plus the 23x18 grid of 16-byte cells.
            assert_eq!(metrics.diagnostic_readback_bytes, 2 * 48 + 23 * 18 * 16);

            let actual = readback_for_qualification(&gpu, &highlighted, &cancellation)
                .expect("GPU Opposed qualification readback");
            Comparison::new(&actual, expected.mosaic.data(), OPPOSED.measure)
                .located(WIDTH, 1)
                .assert_within(format!("Opposed {pattern}, tile edge {edge}"), &OPPOSED);
        }
    }
}

#[test]
#[ignore = "requires a GPU adapter; software validates structure and numerical parity only"]
fn opposed_without_suspected_sites_keeps_the_normalized_mosaic() {
    let _guard = crate::preview::test_support::gpu_test_guard();
    let gpu = processor();
    let cancellation = CancellationToken::new();
    let mut frame = opposed_frame("RGGB");
    // Nothing reaches the detection level.
    frame.mosaic = frame.mosaic.iter().map(|&value| value / 2).collect();
    let description = opposed_description(&frame);
    let (normalized, _) = gpu
        .normalize(
            &frame,
            description.normalization().expect("mosaic sensor"),
            &cancellation,
        )
        .expect("GPU normalization");
    let input = readback_normalized(&gpu, &normalized, &cancellation).expect("input readback");
    let (highlighted, diagnostics, metrics) = gpu
        .apply_highlight(normalized, &description, &cancellation)
        .expect("GPU Opposed highlight");
    assert_eq!(
        diagnostics,
        HighlightDiagnostics::Opposed(rohditor_core::OpposedStats::default())
    );
    assert_eq!(metrics.tiles, 0, "no reconstruction pass runs");
    let output = readback_for_qualification(&gpu, &highlighted, &cancellation).expect("readback");
    assert_eq!(output, input);
}

#[test]
#[ignore = "requires a GPU adapter; validates recovery before any resident state is published"]
fn opposed_observes_cancellation() {
    let _guard = crate::preview::test_support::gpu_test_guard();
    let gpu = processor();
    let frame = opposed_frame("RGGB");
    let description = opposed_description(&frame);
    let (normalized, _) = gpu
        .normalize(
            &frame,
            description.normalization().expect("mosaic sensor"),
            &CancellationToken::new(),
        )
        .expect("GPU normalization");
    let cancelled = CancellationToken::new();
    cancelled.cancel();
    assert!(matches!(
        gpu.apply_highlight(normalized, &description, &cancelled),
        Err(GpuPreviewError::Cancelled)
    ));
}

/// Timing at a representative 24 MP size with several clipped regions; run
/// on real hardware: `cargo test --release -p rohditor-gpu hardware_opposed
/// -- --ignored --nocapture`.
#[test]
#[ignore = "timing on a hardware GPU adapter; prints CPU and GPU Opposed times at 24 MP"]
fn hardware_opposed_timing_at_24_megapixels() {
    let _guard = crate::preview::test_support::gpu_test_guard();
    let gpu = processor();
    let (width, height) = (6000, 4000);
    let mut frame = opposed_frame("RGGB");
    frame.info.width = width;
    frame.info.height = height;
    frame.row_stride = width;
    // Tile the 45x35 scene so the image holds many separate regions.
    let scene = opposed_frame("RGGB").mosaic;
    frame.mosaic = (0..height)
        .flat_map(|y| (0..width).map(move |x| (x, y)))
        .map(|(x, y)| scene[(y % (HEIGHT - 1)) * WIDTH + x % (WIDTH - 1)])
        .collect();
    let description = opposed_description(&frame);
    let HighlightExecution::Opposed(options) = description.highlight_execution() else {
        panic!("Opposed recipe must resolve Opposed execution");
    };
    let cancellation = CancellationToken::new();
    for run in 0..3 {
        let reference = normalize_raw(&frame, RawCropPolicy::Recommended).expect("normalize");
        let started = std::time::Instant::now();
        let expected = rohditor_highlight::reconstruct_opposed(reference, options).expect("CPU");
        let cpu = started.elapsed();
        let (normalized, _) = gpu
            .normalize(
                &frame,
                description.normalization().expect("mosaic sensor"),
                &cancellation,
            )
            .expect("GPU normalization");
        let (_, diagnostics, metrics) = gpu
            .apply_highlight(normalized, &description, &cancellation)
            .expect("GPU Opposed");
        assert_eq!(diagnostics, HighlightDiagnostics::Opposed(expected.stats));
        eprintln!(
            "run {run}: CPU {cpu:?}, GPU total {:?} (processing {:?}), readback {} B, peak {} B",
            metrics.total,
            metrics.processing,
            metrics.diagnostic_readback_bytes,
            metrics.estimated_gpu_bytes
        );
    }
}
