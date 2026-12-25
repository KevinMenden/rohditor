//! CPU/GPU parity of the extended-range (HDR) preview, in the fit preview and at Source 1:1.

use std::time::{Duration, Instant};

use half::f16;
use rohditor_core::{
    CancellationToken, CpuPipeline, OutputPolicy, OutputSize, PipelineError, PreviewOptions,
    RenderOptions,
};
use rohditor_edit::{EditRecipe, NormalizedCropRect};
use rohditor_image::{ExtendedLinearRgbImage, Orientation, RgbPrimaries};
use rohditor_raw::RawFrame;

use super::extended::GpuExtendedFrame;
use super::processor::GpuPreviewProcessor;
use super::test_support::{gpu_test_guard, read_rgba16f, standard_dynamic_recipe};
use crate::GpuPreviewError;
use crate::masks::test_recipes::{colored_frame, noisy_frame};
use crate::test_support::Comparison;
use crate::test_support::hdr::{HEADROOM_STOPS, hdr_frame, hdr_recipes, local_detail_recipe};
use crate::test_support::processors::processors;
use crate::test_support::tolerances::PREVIEW_EXTENDED_LINEAR;

fn cpu_rendition(
    frame: &RawFrame,
    recipe: &EditRecipe,
    options: RenderOptions,
    headroom: f32,
) -> ExtendedLinearRgbImage<f32> {
    CpuPipeline::default()
        .render_extended_export(
            frame,
            recipe,
            options,
            RgbPrimaries::Srgb,
            headroom,
            OutputSize::Original,
        )
        .expect("CPU HDR rendition")
        .image
}

fn assert_matches(
    processor: &GpuPreviewProcessor,
    actual: &GpuExtendedFrame,
    expected: &ExtendedLinearRgbImage<f32>,
    label: String,
) {
    let (width, height) = actual.output_dimensions();
    assert_eq!(
        (width as usize, height as usize),
        (expected.width(), expected.height()),
        "{label}"
    );
    assert_eq!(actual.headroom(), expected.headroom(), "{label}");
    let samples = read_rgba16f(processor, actual.view().texture());
    Comparison::new(&samples, expected.data(), PREVIEW_EXTENDED_LINEAR.measure)
        .located(expected.width(), 3)
        .assert_within(label, &PREVIEW_EXTENDED_LINEAR);
}

#[test]
#[ignore = "requires a GPU adapter; the HDR preview against the CPU reference"]
fn extended_previews_match_the_cpu_in_fit_view_and_at_source_scale() {
    let _guard = gpu_test_guard();
    let mut gpu = processors();
    let cpu = CpuPipeline::default();
    let token = CancellationToken::new();
    let headroom = HEADROOM_STOPS.exp2();
    let mut turned = standard_dynamic_recipe();
    turned.light.exposure_ev = 1.5;
    turned.geometry.crop = Some(NormalizedCropRect {
        left: 0.1,
        top: 0.2,
        right: 0.75,
        bottom: 1.0,
    });
    let cases = (hdr_recipes().into_iter())
        .map(|(name, recipe)| (name, hdr_frame(), recipe))
        .chain([
            (
                "local detail",
                noisy_frame(46, 31, Orientation::Normal),
                local_detail_recipe(),
            ),
            (
                "rotated crop",
                colored_frame(46, 31, Orientation::Rotate90),
                turned,
            ),
        ]);
    for (name, frame, recipe) in cases {
        for output_policy in [OutputPolicy::ChromaCompressToSrgb, OutputPolicy::ClipToSrgb] {
            let options = RenderOptions {
                output_policy,
                ..RenderOptions::default()
            };
            let expected = cpu_rendition(&frame, &recipe, options, headroom);
            // Effect check: the fixture really has highlights above diffuse white.
            let brightest = expected.data().iter().fold(0.0_f32, |a, &b| a.max(b));
            assert!(brightest > 1.5, "{name}: brightest {brightest}");

            let (full, _) = (gpu.export)
                .develop_full_source(&cpu, &frame, &recipe, options, &token)
                .expect("resident source");
            // The fixtures are smaller than the preview, so the fit source is not reduced and the
            // full-size CPU rendition is its reference too.
            let source = gpu.fit_source(
                &frame,
                &recipe,
                PreviewOptions {
                    render: options,
                    ..PreviewOptions::default()
                },
            );
            let fit = (gpu.preview)
                .render_extended(&source, &recipe, output_policy, headroom, None)
                .expect("extended fit preview");
            let label = format!("fit {name} {output_policy:?}");
            assert_matches(&gpu.preview, &fit, &expected, label);
            let shown = (gpu.export.processor)
                .render_spatial_full_extended(&full, &recipe, output_policy, headroom, None, &token)
                .expect("extended Source 1:1");
            let label = format!("Source 1:1 {name} {output_policy:?}");
            assert_matches(&gpu.export.processor, &shown, &expected, label);
        }
    }
}

/// Both renditions share the processor's parameters, tables and presence planes, so each render
/// has to set all it reads, and a reused texture must hold the new headroom's values.
#[test]
#[ignore = "requires a GPU adapter; the SDR and HDR previews rendered in turns"]
fn renditions_do_not_affect_each_other() {
    let _guard = gpu_test_guard();
    let mut gpu = processors();
    let options = RenderOptions::default();
    let policy = options.output_policy;
    let frame = hdr_frame();
    let (_, recipe) = hdr_recipes().remove(0);
    let source = gpu.fit_source(&frame, &recipe, PreviewOptions::default());
    let processor = &gpu.preview;
    let sdr = |reusable| {
        let frame = processor
            .render(&source, &recipe, policy, reusable)
            .expect("SDR preview");
        let codes = processor.readback_display(&frame).expect("readback");
        (frame, codes)
    };
    let (first, before) = sdr(None);
    let mut extended: Option<GpuExtendedFrame> = None;
    for headroom in [8.0, 2.0] {
        let texture = extended
            .as_ref()
            .map(|frame| frame.view().texture().clone());
        let shown = processor
            .render_extended(&source, &recipe, policy, headroom, extended.take())
            .expect("extended preview");
        if let Some(texture) = texture {
            assert_eq!(&texture, shown.view().texture(), "the texture is reused");
        }
        let expected = cpu_rendition(&frame, &recipe, options, headroom);
        assert_matches(processor, &shown, &expected, format!("headroom {headroom}"));
        extended = Some(shown);
    }
    let (_, after) = sdr(Some(first));
    assert_eq!(before, after);
}

#[test]
#[ignore = "requires a GPU adapter; refused headrooms and a cancelled HDR render"]
fn extended_previews_refuse_a_bad_headroom_and_stop_when_cancelled() {
    let _guard = gpu_test_guard();
    let mut gpu = processors();
    let options = RenderOptions::default();
    let policy = options.output_policy;
    let frame = hdr_frame();
    let recipe = standard_dynamic_recipe();
    let token = CancellationToken::new();
    let (full, _) = (gpu.export)
        .develop_full_source(&CpuPipeline::default(), &frame, &recipe, options, &token)
        .expect("resident source");
    let source = gpu.fit_source(&frame, &recipe, PreviewOptions::default());
    let (preview, export) = (&gpu.preview, &gpu.export.processor);
    for headroom in [0.99, f32::NAN, f32::INFINITY, f16::MAX.to_f32() * 2.0] {
        let refused = |result: Result<GpuExtendedFrame, GpuPreviewError>| {
            let reason = PipelineError::InvalidHeadroom { headroom }.to_string();
            matches!(result, Err(GpuPreviewError::InvalidInput { reason: r }) if r == reason)
        };
        assert!(refused(
            preview.render_extended(&source, &recipe, policy, headroom, None)
        ));
        assert!(refused(export.render_spatial_full_extended(
            &full, &recipe, policy, headroom, None, &token
        )));
    }
    token.cancel();
    assert!(matches!(
        export.render_spatial_full_extended(&full, &recipe, policy, 4.0, None, &token),
        Err(GpuPreviewError::Cancelled)
    ));
}

/// What the HDR rendition costs next to the SDR one, on a real GPU.
#[test]
#[ignore = "requires a hardware GPU; prints SDR and HDR preview times for a synthetic 24 MP frame"]
fn hardware_extended_preview_times() {
    let _guard = gpu_test_guard();
    let mut gpu = processors();
    let options = RenderOptions::default();
    let policy = options.output_policy;
    let token = CancellationToken::new();
    let frame = colored_frame(6000, 4000, Orientation::Normal);
    let mut recipe = standard_dynamic_recipe();
    recipe.light.exposure_ev = 1.5;
    let source = gpu.fit_source(&frame, &recipe, PreviewOptions::default());
    let (full, _) = (gpu.export)
        .develop_full_source(&CpuPipeline::default(), &frame, &recipe, options, &token)
        .expect("resident source");
    let median = |processor: &GpuPreviewProcessor, render: &dyn Fn()| {
        // Leaves building the pipeline out of the times.
        render();
        processor.wait_for_queue().expect("queue");
        let mut times = [Duration::ZERO; 9].map(|_| {
            let started = Instant::now();
            render();
            processor.wait_for_queue().expect("queue");
            started.elapsed()
        });
        times.sort_unstable();
        times[times.len() / 2]
    };
    let (fit, shown) = (&gpu.preview, &gpu.export.processor);
    let fit_sdr = median(fit, &|| {
        drop(fit.render(&source, &recipe, policy, None).expect("SDR"));
    });
    let fit_hdr = median(fit, &|| {
        drop(
            fit.render_extended(&source, &recipe, policy, 8.0, None)
                .expect("HDR"),
        );
    });
    let full_sdr = median(shown, &|| {
        drop(
            shown
                .render_spatial_full(&full, &recipe, policy, None)
                .expect("SDR"),
        );
    });
    let full_hdr = median(shown, &|| {
        drop(
            shown
                .render_spatial_full_extended(&full, &recipe, policy, 8.0, None, &token)
                .expect("HDR"),
        );
    });
    eprintln!("fit: SDR {fit_sdr:?}, HDR {fit_hdr:?}; 1:1: SDR {full_sdr:?}, HDR {full_hdr:?}");
}
