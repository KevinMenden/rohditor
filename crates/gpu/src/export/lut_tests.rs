//! CPU/GPU parity of exports with a LUT: both renditions, on every export path and in Source 1:1.
use super::tests::processor;
use super::*;
use crate::lut::test_luts::{LUT_SIZES, test_luts, with_lut};
use crate::masks::test_recipes::colored_frame;
use crate::preview::test_support::{gpu_test_guard, standard_dynamic_recipe};
use crate::test_support::Comparison;
use crate::test_support::tolerances::{DISPLAY, EXPORT_LUT_16_BIT, EXPORT_LUT_EXTENDED};
use rohditor_image::Orientation;

const HEADROOM: f32 = 4.0;

#[test]
#[ignore = "requires a GPU adapter; LUT exports in both renditions against the CPU reference"]
fn lut_exports_match_the_cpu_in_both_renditions() {
    let _guard = gpu_test_guard();
    let mut gpu = processor(false).expect("export device");
    let cpu = CpuPipeline::default().with_luts(test_luts());
    let token = CancellationToken::new();
    let options = RenderOptions::default();
    let depth = OutputBitDepth::Sixteen;
    // Bright enough that the extended rendition has values above 1.0.
    let mut bright = standard_dynamic_recipe();
    bright.light.exposure_ev = 1.5;
    let frame = colored_frame(46, 31, Orientation::Rotate90);
    for (lut_size, amount) in LUT_SIZES.into_iter().flat_map(|n| [(n, 1.0), (n, 0.4)]) {
        let recipe = with_lut(bright.clone(), lut_size, amount);
        for size in [OutputSize::Original, OutputSize::LongEdge { pixels: 29 }] {
            let label = format!("{lut_size} points at {amount}, {size:?}");
            let sdr = |recipe: &EditRecipe| {
                cpu.render_export(
                    &frame,
                    recipe,
                    options,
                    depth,
                    DitherMode::None,
                    size,
                    None,
                    ExportColorSpace::Srgb,
                )
                .expect("CPU export")
                .image
            };
            let expected = sdr(&recipe);
            let actual = gpu
                .render(
                    &cpu,
                    &frame,
                    &recipe,
                    options,
                    depth,
                    DitherMode::None,
                    size,
                    None,
                    ExportColorSpace::Srgb,
                    &token,
                )
                .expect("GPU export");
            Comparison::exports(&actual.image, &expected)
                .assert_within(format!("SDR {label}"), &EXPORT_LUT_16_BIT);
            // Effect check: the LUT moves the picture much further than the tolerance.
            let effect = Comparison::exports(&expected, &sdr(&bright)).mean();
            assert!(effect > 1000.0, "{label}: effect {effect}");

            let primaries = ExportColorSpace::Srgb.display().primaries;
            let expected = cpu
                .render_extended_export(&frame, &recipe, options, primaries, HEADROOM, size)
                .expect("CPU extended rendition")
                .image;
            let brightest = expected.data().iter().fold(0.0_f32, |a, &b| a.max(b));
            assert!(brightest > 1.2, "{label}: brightest {brightest}");
            let (full, metrics) = gpu
                .develop_full_source(&cpu, &frame, &recipe, options, &token)
                .expect("resident source");
            let actual = gpu
                .render_spatial_source(
                    &full,
                    &recipe,
                    options.output_policy,
                    BandOutput::Extended { headroom: HEADROOM },
                    DitherMode::None,
                    (size, None, ExportColorSpace::Srgb.display()),
                    &token,
                    metrics,
                )
                .expect("GPU extended rendition")
                .image
                .into_extended();
            Comparison::new(actual.data(), expected.data(), EXPORT_LUT_EXTENDED.measure)
                .located(actual.width(), 3)
                .assert_within(format!("extended {label}"), &EXPORT_LUT_EXTENDED);
        }
    }
}

#[test]
#[ignore = "requires a GPU adapter; LUTs in an export of a prepared source and in Source 1:1"]
fn lut_prepared_exports_and_source_scale_match_the_cpu() {
    let _guard = gpu_test_guard();
    let mut gpu = processor(false).expect("export device");
    let cpu = CpuPipeline::default().with_luts(test_luts());
    let token = CancellationToken::new();
    let options = RenderOptions::default();
    let policy = options.output_policy;
    let frame = colored_frame(61, 37, Orientation::Normal);
    for lut_size in LUT_SIZES {
        let recipe = with_lut(standard_dynamic_recipe(), lut_size, 0.8);
        let export = |depth| {
            cpu.render_export(
                &frame,
                &recipe,
                options,
                depth,
                DitherMode::None,
                OutputSize::Original,
                None,
                ExportColorSpace::Srgb,
            )
            .expect("CPU export")
            .image
        };

        let prepared = cpu
            .prepare_export_source(&frame, &recipe, options, &token)
            .expect("prepared source");
        let depth = OutputBitDepth::Sixteen;
        let actual = gpu
            .render_prepared(
                cpu.luts(),
                &prepared,
                &recipe,
                policy,
                depth,
                DitherMode::None,
                &token,
            )
            .expect("GPU export");
        Comparison::exports(&actual.image, &export(depth))
            .assert_within(format!("prepared, {lut_size} points"), &EXPORT_LUT_16_BIT);

        let (full, _) = gpu
            .develop_full_source(&cpu, &frame, &recipe, options, &token)
            .expect("resident source");
        let shown = gpu
            .processor
            .render_spatial_full(&full, &recipe, policy, None)
            .expect("Source 1:1");
        let shown = gpu.processor.readback_display(&shown).expect("readback");
        let ExportImage::Rgb8(expected) = export(OutputBitDepth::Eight) else {
            unreachable!("an 8-bit export has 8-bit samples")
        };
        Comparison::display(&shown, expected.data())
            .assert_within(format!("Source 1:1, {lut_size} points"), &DISPLAY);
    }
}
