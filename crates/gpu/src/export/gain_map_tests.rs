//! CPU/GPU parity of the gain-map (HDR) export: the extended-range rendition read back as f32,
//! the 8-bit base and the gain map computed from both, on the direct and the staged (resize)
//! paths, and what the f32 readback costs at 24 MP.
use std::time::Instant;

use super::tests::processor;
use super::*;
use crate::masks::test_recipes::{colored_frame, noisy_frame};
use crate::preview::test_support::gpu_test_guard;
use crate::test_support::Comparison;
use crate::test_support::hdr::{HEADROOM_STOPS, hdr_frame, hdr_recipes, local_detail_recipe};
use crate::test_support::tolerances::{EXPORT_8_BIT, EXPORT_EXTENDED_LINEAR, GAIN_MAP};
use rohditor_image::Orientation;

/// Fails unless the local detail of `recipe` changes the CPU's HDR rendition of `frame`.
fn assert_local_detail_acts(frame: &RawFrame, recipe: &EditRecipe) {
    let mut without = recipe.clone();
    without.local.layers.clear();
    let [with, without] = [recipe, &without].map(|recipe| {
        CpuPipeline::default()
            .render_extended_export(
                frame,
                recipe,
                RenderOptions::default(),
                ExportColorSpace::DisplayP3.display().primaries,
                HEADROOM_STOPS.exp2(),
                OutputSize::Original,
            )
            .expect("CPU HDR rendition")
            .image
    });
    let change = Comparison::new(with.data(), without.data(), EXPORT_EXTENDED_LINEAR.measure);
    change.assert("local detail must act", change.max() >= 20.0);
}

#[test]
#[ignore = "requires a GPU adapter; HDR rendition and gain map against the CPU reference"]
fn extended_rendition_and_gain_map_match_cpu_on_direct_and_staged_paths() {
    let _guard = gpu_test_guard();
    let mut gpu = processor(false).expect("gain-map export device");
    let cpu = CpuPipeline::default();
    let token = CancellationToken::new();
    let headroom = HEADROOM_STOPS.exp2();
    let noisy = noisy_frame(46, 31, Orientation::Normal);
    assert_local_detail_acts(&noisy, &local_detail_recipe());
    let cases = (hdr_recipes().into_iter())
        .map(|(name, recipe)| (name, hdr_frame(), recipe))
        .chain([("local detail", noisy, local_detail_recipe())]);
    for (name, frame, recipe) in cases {
        for size in [OutputSize::Original, OutputSize::LongEdge { pixels: 29 }] {
            for color_space in [ExportColorSpace::DisplayP3, ExportColorSpace::Srgb] {
                for output_policy in [OutputPolicy::ChromaCompressToSrgb, OutputPolicy::ClipToSrgb]
                {
                    let options = RenderOptions {
                        output_policy,
                        ..RenderOptions::default()
                    };
                    let label = format!("{name} {size:?} {color_space:?} {output_policy:?}");
                    let expected = cpu
                        .render_extended_export(
                            &frame,
                            &recipe,
                            options,
                            color_space.display().primaries,
                            headroom,
                            size,
                        )
                        .expect("CPU HDR rendition")
                        .image;
                    let (full, metrics) = gpu
                        .develop_full_source(&cpu, &frame, &recipe, options, &token)
                        .expect("resident source");
                    let actual = gpu
                        .render_spatial_source(
                            &full,
                            &recipe,
                            output_policy,
                            PassOutput {
                                band: BandOutput::Extended { headroom },
                                dithering: DitherMode::None,
                                size,
                                sharpening: None,
                                color_space: color_space.display(),
                            },
                            &token,
                            metrics,
                        )
                        .expect("GPU HDR rendition")
                        .image
                        .into_extended();
                    assert_eq!(
                        (actual.width(), actual.height(), actual.primaries()),
                        (expected.width(), expected.height(), expected.primaries()),
                        "{label}"
                    );
                    assert_eq!(actual.headroom(), headroom, "{label}");
                    // Effect check: the fixture really has highlights above diffuse white.
                    let brightest = expected.data().iter().fold(0.0_f32, |a, &b| a.max(b));
                    assert!(brightest > 1.5, "{label}: brightest {brightest}");
                    let comparison = Comparison::new(
                        actual.data(),
                        expected.data(),
                        EXPORT_EXTENDED_LINEAR.measure,
                    )
                    .located(actual.width(), 3);
                    comparison
                        .assert_within(format!("HDR rendition {label}"), &EXPORT_EXTENDED_LINEAR);

                    let expected = cpu
                        .render_gain_map_export(
                            &frame,
                            &recipe,
                            options,
                            DitherMode::None,
                            size,
                            color_space,
                            HEADROOM_STOPS,
                        )
                        .expect("CPU gain-map export")
                        .image;
                    let actual = gpu
                        .render_gain_map(
                            &cpu,
                            &frame,
                            &recipe,
                            options,
                            DitherMode::None,
                            size,
                            color_space,
                            HEADROOM_STOPS,
                            &token,
                        )
                        .expect("GPU gain-map export")
                        .image;
                    assert_eq!(actual.metadata, expected.metadata, "{label}");
                    Comparison::new(
                        actual.base.data(),
                        expected.base.data(),
                        EXPORT_8_BIT.measure,
                    )
                    .located(actual.base.width(), 3)
                    .assert_within(format!("SDR base {label}"), &EXPORT_8_BIT);
                    assert_eq!(
                        (actual.gain_map.width(), actual.gain_map.height()),
                        (expected.gain_map.width(), expected.gain_map.height()),
                        "{label}"
                    );
                    Comparison::new(
                        actual.gain_map.data(),
                        expected.gain_map.data(),
                        GAIN_MAP.measure,
                    )
                    .located(actual.gain_map.width(), 1)
                    .assert_within(format!("gain map {label}"), &GAIN_MAP);
                }
            }
        }
    }
}

/// The issue's open question: what the full-resolution f32 readback of the HDR rendition
/// costs. Prints the GPU passes' times and estimates next to the CPU reference's.
#[test]
#[ignore = "requires a GPU adapter; prints gain-map export times and memory for a synthetic 24 MP frame"]
fn hardware_gain_map_export_costs_at_24mp() {
    let _guard = gpu_test_guard();
    let mut gpu = processor(false).expect("gain-map export device");
    let cpu = CpuPipeline::default();
    let frame = colored_frame(6000, 4000, Orientation::Normal);
    let (_, recipe) = hdr_recipes().remove(0);
    let token = CancellationToken::new();
    for size in [OutputSize::Original, OutputSize::LongEdge { pixels: 2048 }] {
        let started = Instant::now();
        let actual = gpu
            .render_gain_map(
                &cpu,
                &frame,
                &recipe,
                RenderOptions::default(),
                DitherMode::None,
                size,
                ExportColorSpace::DisplayP3,
                HEADROOM_STOPS,
                &token,
            )
            .expect("GPU gain-map export");
        let gpu_time = started.elapsed();
        let started = Instant::now();
        let expected = cpu
            .render_gain_map_export(
                &frame,
                &recipe,
                RenderOptions::default(),
                DitherMode::None,
                size,
                ExportColorSpace::DisplayP3,
                HEADROOM_STOPS,
            )
            .expect("CPU gain-map export");
        let cpu_time = started.elapsed();
        let pixels = actual.image.base.width() * actual.image.base.height();
        eprintln!(
            "{size:?} ({}x{}): GPU {gpu_time:?} (base pass {:?}, HDR pass {:?}, gain map {:?}); \
             f32 HDR rendition {} MiB, 8-bit base {} MiB; GPU estimate {} MiB; \
             CPU buffer estimate {} MiB (base pass alone {} MiB) | CPU reference {cpu_time:?}, \
             estimated peak {} MiB; max gain-map difference {}",
            actual.image.base.width(),
            actual.image.base.height(),
            actual.base.color_and_readback_time,
            actual.hdr.color_and_readback_time,
            actual.gain_map_time,
            (pixels * 12) >> 20,
            (pixels * 3) >> 20,
            actual
                .base
                .estimated_gpu_bytes
                .max(actual.hdr.estimated_gpu_bytes)
                >> 20,
            actual.estimated_cpu_bytes >> 20,
            actual.base.estimated_cpu_bytes >> 20,
            expected.memory.estimated_peak_bytes >> 20,
            Comparison::new(
                actual.image.gain_map.data(),
                expected.image.gain_map.data(),
                GAIN_MAP.measure,
            )
            .max(),
        );
    }
}
