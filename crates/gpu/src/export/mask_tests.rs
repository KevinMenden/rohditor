//! CPU/GPU mask parity at full resolution, and what brush layers cost an export.
use super::memory_tests::measure;
use super::tests::processor;
use super::*;
use crate::masks::test_recipes::{
    brush, colored_frame, component, layer, mask_recipes, with_unique_ids,
};
use crate::preview::test_support::{gpu_test_guard, neutral_recipe};
use crate::test_support::Comparison;
use crate::test_support::tolerances;
use rohditor_core::{ExportColorSpace, OutputMedium, OutputSharpeningStrength, sample_color_range};
use rohditor_edit::{ColorSample, LocalSettings, MaskMode, NormalizedCropRect};
use rohditor_image::Orientation;

fn frame_sample(cpu: &CpuPipeline, frame: &RawFrame, recipe: &EditRecipe) -> ColorSample {
    let base = cpu
        .prepare_preview_base(
            frame,
            recipe,
            rohditor_core::PreviewOptions {
                render: RenderOptions::default(),
                max_long_edge: frame.info.width.max(frame.info.height),
            },
            &rohditor_core::CancellationToken::new(),
        )
        .expect("fixture base");
    sample_color_range(
        base.image(),
        base.source_orientation(),
        recipe,
        (0.35, 0.65),
    )
    .expect("the fixture has color there")
}

#[test]
#[ignore = "requires a GPU adapter; mask parity through every export path against the CPU reference"]
fn slow_exported_masks_match_cpu_at_full_resolution_with_orientation_and_crop() {
    let _guard = gpu_test_guard();
    let mut gpu = processor(false).expect("export device");
    let cpu = CpuPipeline::default();
    let token = CancellationToken::new();
    let sharpened = Some(OutputSharpening {
        medium: OutputMedium::Screen,
        strength: OutputSharpeningStrength::Standard,
    });
    let sizes = [
        ("full", OutputSize::Original, None),
        ("reduced", OutputSize::LongEdge { pixels: 130 }, None),
        ("sharpened", OutputSize::Original, sharpened),
        (
            "reduced sharpened",
            OutputSize::LongEdge { pixels: 170 },
            sharpened,
        ),
    ];
    let crops = [
        None,
        Some(NormalizedCropRect {
            left: 0.08,
            top: 0.12,
            right: 0.8,
            bottom: 0.95,
        }),
    ];
    for orientation in [
        Orientation::Normal,
        Orientation::Rotate90,
        Orientation::Transverse,
    ] {
        let frame = colored_frame(301, 197, orientation);
        let base = neutral_recipe();
        for (name, mut recipe) in mask_recipes(&base, frame_sample(&cpu, &frame, &base)) {
            // A mask that selects nothing would pass parity without testing anything.
            let options = RenderOptions::default();
            let unmasked = cpu
                .render_export(
                    &frame,
                    &base,
                    options,
                    OutputBitDepth::Eight,
                    DitherMode::None,
                    OutputSize::Original,
                    None,
                    ExportColorSpace::Srgb,
                )
                .expect("CPU export");
            let masked = cpu
                .render_export(
                    &frame,
                    &recipe,
                    options,
                    OutputBitDepth::Eight,
                    DitherMode::None,
                    OutputSize::Original,
                    None,
                    ExportColorSpace::Srgb,
                )
                .expect("CPU export");
            let change = Comparison::exports(&masked.image, &unmasked.image);
            change.assert(
                format_args!("{name} {orientation:?} must change the image by at least 8 codes"),
                change.max() >= 8.0,
            );
            let mut worst = [(0.0_f64, 0.0_f64); 2];
            for crop in crops {
                recipe.geometry.crop = crop;
                for (size_name, size, sharpening) in sizes {
                    for (slot, depth) in [OutputBitDepth::Eight, OutputBitDepth::Sixteen]
                        .into_iter()
                        .enumerate()
                    {
                        let options = RenderOptions::default();
                        let expected = cpu
                            .render_export(
                                &frame,
                                &recipe,
                                options,
                                depth,
                                DitherMode::None,
                                size,
                                sharpening,
                                ExportColorSpace::Srgb,
                            )
                            .expect("CPU export");
                        let actual = gpu
                            .render(
                                &cpu,
                                &frame,
                                &recipe,
                                options,
                                depth,
                                DitherMode::None,
                                size,
                                sharpening,
                                ExportColorSpace::Srgb,
                                &token,
                            )
                            .expect("GPU export");
                        let comparison = Comparison::exports(&actual.image, &expected.image);
                        worst[slot] = (
                            worst[slot].0.max(comparison.max()),
                            worst[slot].1.max(comparison.mean()),
                        );
                        // The 16-bit bound is an outlier rule: the GPU and CPU sensor stages
                        // differ slightly and a mask's gain amplifies that (see the table).
                        comparison.assert_within(
                            format!("{name} {orientation:?} {size_name} {crop:?} {depth:?}"),
                            tolerances::export_masks(depth),
                        );
                    }
                }
            }
            eprintln!(
                "export {name} {orientation:?}: 8-bit max {} worst-crop mean {:.4}; 16-bit max {} worst-crop mean {:.3}",
                worst[0].0, worst[0].1, worst[1].0, worst[1].1
            );
        }
    }
}

/// The prepared path takes the CPU's own reconstruction, so it isolates the color pass and its
/// masks from small GPU/CPU sensor differences. It also has its own band loop and bindings.
#[test]
#[ignore = "requires a GPU adapter; mask parity on a CPU-prepared source, without the GPU sensor stages"]
fn slow_prepared_export_masks_match_cpu_without_sensor_differences() {
    let _guard = gpu_test_guard();
    let mut gpu = processor(false).expect("export device");
    let cpu = CpuPipeline::default();
    let token = CancellationToken::new();
    for orientation in [
        Orientation::Normal,
        Orientation::Rotate90,
        Orientation::Transverse,
    ] {
        let frame = colored_frame(301, 197, orientation);
        let base = neutral_recipe();
        let mut cases = vec![("no masks", base.clone())];
        cases.extend(mask_recipes(&base, frame_sample(&cpu, &frame, &base)));
        for (name, mut recipe) in cases {
            recipe.geometry.crop = Some(NormalizedCropRect {
                left: 0.08,
                top: 0.12,
                right: 0.8,
                bottom: 0.95,
            });
            let options = RenderOptions::default();
            let prepared = cpu
                .prepare_export_source(&frame, &recipe, options, &token)
                .expect("prepared source");
            let mut worst = (0.0_f64, 0.0_f64);
            for depth in [OutputBitDepth::Eight, OutputBitDepth::Sixteen] {
                let expected = cpu
                    .render_export(
                        &frame,
                        &recipe,
                        options,
                        depth,
                        DitherMode::None,
                        OutputSize::Original,
                        None,
                        ExportColorSpace::Srgb,
                    )
                    .expect("CPU export");
                let actual = gpu
                    .render_prepared(
                        cpu.luts(),
                        &prepared,
                        &recipe,
                        options.output_policy,
                        depth,
                        DitherMode::None,
                        &token,
                    )
                    .expect("GPU export");
                let comparison = Comparison::exports(&actual.image, &expected.image);
                if depth == OutputBitDepth::Sixteen {
                    worst = (comparison.max(), comparison.mean());
                }
                comparison.assert_within(
                    format!("{name} {orientation:?} {depth:?}"),
                    tolerances::export_masks_prepared(depth),
                );
            }
            eprintln!(
                "prepared {name} {orientation:?}: 16-bit max {} mean {:.3}",
                worst.0, worst.1
            );
        }
    }
}

/// Reservations and measured memory with 8 brush layers. The kernel's numbers include everything
/// else on the card, so they are printed as growth over the level just before the export.
#[test]
#[ignore = "requires a hardware GPU; prints reservation peak and VRAM at 24 and 48 MP"]
fn hardware_eight_brush_layer_export_memory_at_24_and_48_mp() {
    let _guard = gpu_test_guard();
    let Some(mut gpu) = processor(true) else {
        return;
    };
    let cpu = CpuPipeline::default();
    let token = CancellationToken::new();
    let settings = LocalSettings {
        exposure_ev: 0.3,
        contrast: 0.2,
        ..LocalSettings::default()
    };
    let mut painted = neutral_recipe();
    painted.local.layers = with_unique_ids(
        (0..8)
            .map(|index| {
                layer(
                    vec![component(MaskMode::Add, false, brush(index as f32 / 40.0))],
                    settings,
                )
            })
            .collect(),
    );
    let plain = neutral_recipe();
    for (name, width, height) in [("24 MP", 6000, 4000), ("48 MP", 8000, 6000)] {
        let frame = colored_frame(width, height, Orientation::Normal);
        for (recipe_name, recipe) in [("no masks", &plain), ("8 brush layers", &painted)] {
            let (result, elapsed, peaks) = measure(|| {
                gpu.render(
                    &cpu,
                    &frame,
                    recipe,
                    RenderOptions::default(),
                    OutputBitDepth::Sixteen,
                    DitherMode::None,
                    OutputSize::Original,
                    None,
                    ExportColorSpace::Srgb,
                    &token,
                )
            });
            let result = result.expect("GPU export");
            eprintln!(
                "{name} {recipe_name}: {elapsed:?}, {}, uploaded {} MiB, estimate {} MiB",
                peaks.describe(),
                result.uploaded_bytes >> 20,
                result.estimated_gpu_bytes >> 20,
            );
        }
    }
}

#[test]
#[ignore = "requires a GPU adapter; refined mask parity through full-resolution export paths"]
fn exported_refined_masks_match_cpu_at_full_resolution() {
    let _guard = gpu_test_guard();
    let Some(mut gpu) = processor(false) else {
        return;
    };
    let cpu = CpuPipeline::default();
    let token = CancellationToken::new();
    let sharpened = Some(OutputSharpening {
        medium: OutputMedium::Screen,
        strength: OutputSharpeningStrength::Standard,
    });
    let sizes = [
        ("full", OutputSize::Original, None),
        ("reduced", OutputSize::LongEdge { pixels: 130 }, None),
        ("sharpened", OutputSize::Original, sharpened),
        (
            "reduced sharpened",
            OutputSize::LongEdge { pixels: 170 },
            sharpened,
        ),
    ];
    let crops = [
        None,
        Some(NormalizedCropRect {
            left: 0.08,
            top: 0.12,
            right: 0.8,
            bottom: 0.95,
        }),
    ];
    for orientation in [Orientation::Normal, Orientation::Rotate90] {
        let frame = colored_frame(301, 197, orientation);
        let mut recipe = neutral_recipe();
        let mut refined = layer(
            vec![component(MaskMode::Add, false, brush(0.0))],
            LocalSettings {
                exposure_ev: 0.9,
                contrast: 0.25,
                saturation: 0.2,
                ..LocalSettings::default()
            },
        );
        refined.refine = rohditor_edit::EdgeRefinement {
            radius: 0.05,
            strength: 0.85,
        };
        refined.opacity = 0.85;
        recipe.local.layers = with_unique_ids(vec![refined]);

        for crop in crops {
            recipe.geometry.crop = crop;
            for (size_name, size, sharpening) in sizes {
                for depth in [OutputBitDepth::Eight, OutputBitDepth::Sixteen] {
                    let expected = cpu
                        .render_export(
                            &frame,
                            &recipe,
                            RenderOptions::default(),
                            depth,
                            DitherMode::None,
                            size,
                            sharpening,
                            ExportColorSpace::Srgb,
                        )
                        .expect("CPU export");
                    let actual = gpu
                        .render(
                            &cpu,
                            &frame,
                            &recipe,
                            RenderOptions::default(),
                            depth,
                            DitherMode::None,
                            size,
                            sharpening,
                            ExportColorSpace::Srgb,
                            &token,
                        )
                        .expect("GPU export");
                    Comparison::exports(&actual.image, &expected.image).assert_within(
                        format_args!("{orientation:?} crop={crop:?} {size_name} {depth:?}"),
                        tolerances::export_masks(depth),
                    );
                }
            }
        }
    }
}
