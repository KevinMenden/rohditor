//! CPU source-scale (1:1) previews: what they reuse, and what they keep for the fit view.

use std::time::Instant;

use rohditor_core::{CancellationToken, OpticsService, PluginSet, PreviewOptions, RenderOptions};
use rohditor_edit::{
    EditRecipe, HighlightMethod, LensProfileSelection, LinearGradient, LocalDetail, LocalSettings,
    MaskComponent, MaskLayer, MaskMode, MaskPoint, MaskShape, RetouchMode, RetouchSpot,
    WhiteBalance,
};
use rohditor_raw::{
    EmbeddedCorrectionSource, EmbeddedLensCorrection, RadialCurve, RadialFrame, RawFrame,
};

use super::preview_job::{process_preview, process_source_scale_preview};
use super::*;
use crate::coordinator::test_support::sized_frame;
use crate::document::PreviewTicket;

/// A noisy gradient with edges and clipped highlights, so every stage has work to do.
fn textured_frame(width: usize, height: usize) -> RawFrame {
    let mut frame = sized_frame(width, height);
    frame.mosaic = (0..width * height)
        .map(|index| {
            let (x, y) = (index % width, index / width);
            let mut value = 9_000.0 + 60_000.0 * x as f32 / width as f32;
            if (y / 7) % 2 == 0 && x > width / 3 {
                value -= 7_000.0;
            }
            let grain = ((index as u32).wrapping_mul(2_654_435_761) >> 20) as f32 - 2_048.0;
            (value + 0.6 * grain).clamp(0.0, 65_535.0) as u16
        })
        .collect::<Vec<_>>()
        .into();
    frame.info.embedded_lens_correction = Some(EmbeddedLensCorrection {
        source: EmbeddedCorrectionSource::Dng,
        frame: RadialFrame::FrameCenter,
        distortion: Some(RadialCurve {
            knots: vec![[0.0, 1.0], [1.0, 0.97]],
        }),
        chromatic_aberration: None,
        vignetting: None,
    });
    frame
}

/// Noise reduction, sharpening and defringe on, as in the measurements of #752.
fn detail_recipe() -> EditRecipe {
    let mut recipe = EditRecipe::default();
    recipe.noise_reduction.chroma = 0.5;
    recipe.noise_reduction.luminance = 0.3;
    recipe.capture_sharpening.enabled = true;
    recipe.defringe.purple_amount = 0.5;
    recipe
}

struct Harness {
    frame: Arc<RawFrame>,
    pipeline: CpuPipeline,
    cache: PreviewCache,
    revision: u64,
}

impl Harness {
    fn new(width: usize, height: usize) -> Self {
        let optics = OpticsService::load_bundled().expect("bundled optics load");
        Self {
            frame: Arc::new(textured_frame(width, height)),
            pipeline: CpuPipeline::new(Arc::new(optics)),
            cache: PreviewCache::default(),
            revision: 0,
        }
    }

    /// The shown image and its diagnostics.
    fn render(
        &mut self,
        recipe: &EditRecipe,
        resolution: PreviewResolution,
    ) -> (WorkerImage, WorkerPreviewDiagnostics) {
        self.revision += 1;
        let job = PreviewJob {
            ticket: PreviewTicket::edited(1, self.revision, self.revision),
            photo_id: 1,
            development: Development::Edit,
            frame: Arc::clone(&self.frame),
            recipe: recipe.clone(),
            options: PreviewOptions::default(),
            plugins: PluginSet::default(),
            backend: PreviewBackend::Cpu,
            resolution,
        };
        let process = match resolution {
            PreviewResolution::Fit => process_preview,
            PreviewResolution::SourceScale => process_source_scale_preview,
        };
        let (sender, receiver) = mpsc::channel();
        let completion = process(
            job,
            &EventSink::new(sender, crate::wake::noop()),
            &CancellationToken::new(),
            &self.pipeline,
            &mut self.cache,
        );
        assert_eq!(completion, PreviewCompletion::Completed);
        receiver
            .try_iter()
            .find_map(|event| match event {
                WorkerEvent::PreviewReady {
                    image, diagnostics, ..
                } => Some((image, diagnostics)),
                _ => None,
            })
            .expect("a completed preview is sent")
    }

    /// Render `recipe` at 1:1 and check it against a render without any cache.
    fn source_scale(&mut self, recipe: &EditRecipe) -> WorkerPreviewDiagnostics {
        let (shown, diagnostics) = self.render(recipe, PreviewResolution::SourceScale);
        let reference = self
            .pipeline
            .render_source_scale_preview(
                &self.frame,
                recipe,
                RenderOptions::default(),
                &CancellationToken::new(),
            )
            .expect("reference renders");
        let reference = WorkerImage::from_display(reference.image).expect("reference converts");
        assert_eq!(
            (shown.width, shown.height),
            (reference.width, reference.height)
        );
        assert!(shown.pixels == reference.pixels, "pixels differ");
        diagnostics
    }
}

#[test]
fn a_second_source_scale_render_reuses_the_camera_source_and_gives_the_same_pixels() {
    let mut optics = EditRecipe::default();
    optics.optics.profile = LensProfileSelection::Embedded;
    let mut clip = EditRecipe::default();
    clip.raw.highlights.method = HighlightMethod::Clip;
    let mut detail_and_optics = detail_recipe();
    detail_and_optics.optics.profile = LensProfileSelection::Embedded;
    let mut retouched = EditRecipe::default();
    retouched.retouch.spots.push(RetouchSpot {
        mode: RetouchMode::Heal,
        points: vec![MaskPoint { x: 0.3, y: 0.5 }],
        radius: 0.1,
        feather: 0.5,
        opacity: 1.0,
        source_offset: MaskPoint { x: 0.3, y: 0.0 },
    });
    for mut recipe in [
        EditRecipe::default(),
        retouched,
        optics,
        clip,
        detail_recipe(),
        detail_and_optics,
    ] {
        let mut harness = Harness::new(96, 64);
        let first = harness.source_scale(&recipe);
        assert!(!first.cache_hits.reconstructed);
        assert!(!first.timings.demosaic.is_zero());

        recipe.light.exposure_ev = 0.7;
        let second = harness.source_scale(&recipe);
        assert!(second.cache_hits.reconstructed);
        assert!(second.timings.normalization.is_zero());
        assert!(second.timings.demosaic.is_zero());
        assert!(second.timings.luminance_noise_reduction.is_zero());
        assert!(second.timings.capture_sharpening.is_zero());
        assert_eq!(second.cache_resident_bytes, first.cache_resident_bytes);

        recipe.color.white_balance = WhiteBalance::ManualMultipliers {
            red: 1.6,
            green: 1.0,
            blue: 0.8,
        };
        let balanced = harness.source_scale(&recipe);
        // Clip limits the channels by the white balance, before the demosaic.
        let clips = recipe.raw.highlights.method == HighlightMethod::Clip;
        assert_eq!(balanced.cache_hits.reconstructed, !clips);
    }
}

#[test]
fn a_detail_slider_at_source_scale_keeps_the_demosaiced_image() {
    let mut harness = Harness::new(96, 64);
    let mut recipe = detail_recipe();
    harness.source_scale(&recipe);
    recipe.noise_reduction.luminance = 0.6;
    let moved = harness.source_scale(&recipe);
    assert!(moved.timings.demosaic.is_zero());
    assert!(!moved.timings.luminance_noise_reduction.is_zero());
}

#[test]
fn the_fit_view_and_source_scale_share_the_camera_source_and_the_fit_levels_stay() {
    let mut harness = Harness::new(96, 64);
    let mut recipe = detail_recipe();
    let (fit, _) = harness.render(&recipe, PreviewResolution::Fit);
    let source_scale = harness.source_scale(&recipe);
    assert!(source_scale.timings.demosaic.is_zero());

    let (again, diagnostics) = harness.render(&recipe, PreviewResolution::Fit);
    assert!(diagnostics.cache_hits.adjusted);
    assert_eq!(fit.pixels, again.pixels);

    recipe.light.exposure_ev = 0.7;
    harness.source_scale(&recipe);
    let (_, diagnostics) = harness.render(&recipe, PreviewResolution::Fit);
    assert!(diagnostics.cache_hits.demosaiced);
}

#[test]
fn local_detail_at_source_scale_is_developed_without_the_cache() {
    let mut harness = Harness::new(96, 64);
    let mut recipe = detail_recipe();
    harness.source_scale(&recipe);
    recipe.local.layers.push(MaskLayer {
        refine: Default::default(),
        id: 0,
        name: String::new(),
        enabled: true,
        opacity: 1.0,
        components: vec![MaskComponent {
            mode: MaskMode::Add,
            invert: false,
            shape: MaskShape::Linear(LinearGradient {
                start: MaskPoint { x: 0.1, y: 0.5 },
                end: MaskPoint { x: 0.9, y: 0.5 },
            }),
        }],
        settings: LocalSettings {
            detail: LocalDetail {
                sharpening: 0.5,
                ..LocalDetail::default()
            },
            ..LocalSettings::default()
        },
    });
    let diagnostics = harness.source_scale(&recipe);
    assert_eq!(diagnostics.cache_resident_bytes, 0);
}

/// Exposure steps on the CPU at 24 MP, in both views and back.
#[test]
#[ignore = "prints CPU source-scale slider latency at 24 MP"]
fn source_scale_slider_latency_at_24_mp() {
    let mut harness = Harness::new(6000, 4000);
    for (name, mut recipe) in [
        ("defaults", EditRecipe::default()),
        ("noise reduction, sharpening, defringe", detail_recipe()),
    ] {
        let mut step = |label: &str, resolution| {
            recipe.light.exposure_ev += 0.05;
            let started = Instant::now();
            let (_, diagnostics) = harness.render(&recipe, resolution);
            eprintln!(
                "{name}, {label}: {:.2} s, cache {} MiB",
                started.elapsed().as_secs_f64(),
                diagnostics.cache_resident_bytes >> 20
            );
        };
        step("fit, first", PreviewResolution::Fit);
        step("fit, exposure moved", PreviewResolution::Fit);
        step("1:1, first", PreviewResolution::SourceScale);
        for _ in 0..5 {
            step("1:1, exposure moved", PreviewResolution::SourceScale);
        }
        step("back to fit", PreviewResolution::Fit);
    }
}
