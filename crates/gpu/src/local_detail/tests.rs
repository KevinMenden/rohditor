//! Mask layers with their own detail settings: the GPU blends its developed copies exactly where
//! the CPU does (`LocalStage::blend_detail`), in the fit preview, Source 1:1 and every export.

use rohditor_core::{
    CancellationToken, CpuPipeline, DitherMode, ExportColorSpace, ExportImage, OutputBitDepth,
    OutputMedium, OutputPolicy, OutputSharpening, OutputSharpeningStrength, OutputSize,
    PreviewOptions, RenderOptions, local_detail_variants,
};
use rohditor_edit::{
    EditRecipe, LensProfileSelection, LocalDetail, LocalSettings, LuminanceRange, MaskLayer,
    MaskMode, MaskShape, NormalizedCropRect,
};
use rohditor_image::Orientation;
use rohditor_raw::RawFrame;

use super::*;
use crate::masks::test_recipes::{
    brush, component, layer, linear, luminance, noisy_frame, radial, with_unique_ids,
};
use crate::preview::test_support::{gpu_test_guard, neutral_recipe, retouch_spots};
use crate::test_support::Comparison;
use crate::test_support::tolerances::{
    DISPLAY, EXPORT_STRAIGHTENED_8_BIT, LOCAL_MATCHES_GLOBAL_DETAIL, export,
};
use crate::{GpuExportProcessor, GpuPreviewProcessor, GpuSensorProcessor, GpuSpatialProcessor};

const FIXTURE: (usize, usize) = (301, 197);

/// The processors of a device, as the engine (preview) and an export worker hold them.
pub(super) struct Processors {
    pub(super) export: GpuExportProcessor,
    sensor: GpuSensorProcessor,
    spatial: GpuSpatialProcessor,
    preview: GpuPreviewProcessor,
}

pub(super) fn processors() -> Processors {
    let adapter = crate::request_hardware_adapter().expect("GPU adapter");
    let (device, queue) = pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor {
        required_limits: wgpu::Limits::default().using_resolution(adapter.limits()),
        ..Default::default()
    }))
    .expect("device");
    let format = wgpu::TextureFormat::Rgba8Unorm;
    Processors {
        export: GpuExportProcessor::new(&adapter, &device, &queue).expect("export"),
        sensor: GpuSensorProcessor::new(&adapter, &device, &queue).expect("sensor"),
        spatial: GpuSpatialProcessor::new(&device, &queue).expect("spatial"),
        preview: GpuPreviewProcessor::new(&adapter, &device, &queue, format).expect("preview"),
    }
}

impl Processors {
    /// The fit preview source of `recipe`, with a copy per local detail setting.
    fn fit_source(
        &mut self,
        frame: &RawFrame,
        recipe: &EditRecipe,
        options: PreviewOptions,
    ) -> crate::GpuPreviewSource {
        let mut develop = |recipe: &EditRecipe| {
            let (cpu, token) = (CpuPipeline::default(), CancellationToken::new());
            let (developed, _) = (self.sensor)
                .develop(&cpu, frame, recipe, options, &token)
                .expect("sensor");
            let description = developed.initial_description().clone();
            let (preview, mut metrics) = (self.spatial)
                .reduce_preview(developed.captured(), description, &token)
                .expect("reduction");
            (self.spatial)
                .retouch_preview(preview, recipe, &mut metrics, &token)
                .expect("retouch")
        };
        let base = develop(recipe);
        let copies = local_detail_variants(recipe)
            .into_iter()
            .map(|settings| develop(&recipe.with_detail_settings(settings)))
            .collect();
        let source = base.with_detail_copies(copies).expect("copies of the base");
        (self.preview)
            .adopt_spatial_preview(source, recipe)
            .expect("fit source")
    }

    fn fit_display(
        &self,
        source: &crate::GpuPreviewSource,
        recipe: &EditRecipe,
    ) -> crate::GpuDisplayReadback {
        let frame = (self.preview)
            .render(source, recipe, OutputPolicy::ClipToSrgb, None)
            .expect("fit render");
        self.preview.readback_display(&frame).expect("readback")
    }
}

fn detail(luminance_noise: f32, chroma_noise: f32, moire: i8, sharpening: f32) -> LocalDetail {
    LocalDetail {
        chroma_noise,
        luminance_noise,
        false_color_steps: moire,
        sharpening,
    }
}

fn detail_layer(shape: MaskShape, detail: LocalDetail) -> MaskLayer {
    layer(
        vec![component(MaskMode::Add, false, shape)],
        LocalSettings {
            detail,
            ..LocalSettings::default()
        },
    )
}

fn recipe_with(layers: Vec<MaskLayer>) -> EditRecipe {
    let mut recipe = neutral_recipe();
    recipe.local.layers = with_unique_ids(layers);
    recipe.validate().expect("fixture recipe");
    recipe
}

/// Two overlapping layers that share a copy, and one over both with a copy of its own.
pub(super) fn overlapping_layers() -> Vec<MaskLayer> {
    let noise = detail(0.7, 0.6, 0, 0.0);
    let mut faint = detail_layer(radial(), noise);
    faint.opacity = 0.6;
    vec![
        detail_layer(linear(), noise),
        faint,
        detail_layer(brush(0.0), detail(0.0, 0.0, 2, 0.8)),
    ]
}

fn cases() -> Vec<(&'static str, EditRecipe)> {
    let one = |detail| recipe_with(vec![detail_layer(linear(), detail)]);
    let mut selective = detail_layer(luminance(), detail(0.8, 0.5, 0, 0.0));
    selective.settings.exposure_ev = 0.9;
    selective.settings.saturation = 0.4;
    // The range mask selects on the base, not on what the layer below blended into it.
    let range = recipe_with(vec![
        detail_layer(brush(0.1), detail(0.0, 0.0, 0, 1.0)),
        selective,
    ]);
    let mut taken_away = one(detail(-0.6, -0.6, 0, 0.0));
    taken_away.noise_reduction.luminance = 0.6;
    taken_away.noise_reduction.chroma = 0.6;
    let mut retouched = recipe_with(overlapping_layers());
    retouched.retouch.spots = retouch_spots();
    let mut presence = recipe_with(overlapping_layers());
    presence.presence.clarity = 0.5;
    presence.presence.dehaze = 0.3;
    presence.local.layers[1].settings.presence.texture = 0.6;
    vec![
        ("luminance noise", one(detail(0.8, 0.0, 0, 0.0))),
        ("chroma noise", one(detail(0.0, 0.8, 0, 0.0))),
        ("moire", one(detail(0.0, 0.0, 3, 0.0))),
        ("sharpening", one(detail(0.0, 0.0, 0, 1.0))),
        ("overlapping layers", recipe_with(overlapping_layers())),
        ("range mask with exposure", range),
        ("global noise reduction taken away", taken_away),
        ("retouch", retouched),
        ("presence", presence),
    ]
}

/// The same frame with an embedded lens profile, and `recipe` using it and defringe.
fn with_optics(frame: &RawFrame, recipe: &EditRecipe) -> (RawFrame, EditRecipe) {
    let mut frame = frame.clone();
    frame.info.embedded_lens_correction = Some(crate::spatial::tests::embedded_correction());
    let mut recipe = recipe.clone();
    recipe.optics.profile = LensProfileSelection::Embedded;
    recipe.defringe.purple_amount = 1.0;
    recipe.defringe.purple_hue = [250.0, 330.0];
    (frame, recipe)
}

fn cpu_export(
    frame: &RawFrame,
    recipe: &EditRecipe,
    depth: OutputBitDepth,
    (size, sharpening): (OutputSize, Option<OutputSharpening>),
) -> ExportImage {
    CpuPipeline::default()
        .render_export(
            frame,
            recipe,
            RenderOptions::default(),
            depth,
            DitherMode::None,
            size,
            sharpening,
            ExportColorSpace::Srgb,
        )
        .expect("CPU export")
        .image
}

pub(super) fn gpu_export(
    gpu: &mut GpuExportProcessor,
    frame: &RawFrame,
    recipe: &EditRecipe,
    depth: OutputBitDepth,
    (size, sharpening): (OutputSize, Option<OutputSharpening>),
) -> Result<crate::GpuExportResult, GpuPreviewError> {
    gpu.render(
        &CpuPipeline::default(),
        frame,
        recipe,
        RenderOptions::default(),
        depth,
        DitherMode::None,
        size,
        sharpening,
        ExportColorSpace::Srgb,
        &CancellationToken::new(),
    )
}

const FULL: (OutputSize, Option<OutputSharpening>) = (OutputSize::Original, None);

/// Fails unless the local detail of `recipe` changes the CPU's own image.
fn assert_acts(name: &str, frame: &RawFrame, recipe: &EditRecipe) {
    let mut without = recipe.clone();
    for layer in &mut without.local.layers {
        layer.settings.detail = LocalDetail::default();
    }
    let [with, without] =
        [recipe, &without].map(|recipe| cpu_export(frame, recipe, OutputBitDepth::Eight, FULL));
    let change = Comparison::exports(&with, &without);
    change.assert(
        format_args!("{name}: local detail must act"),
        change.max() >= 8.0,
    );
}

fn assert_exports_match(
    gpu: &mut GpuExportProcessor,
    name: &str,
    frame: &RawFrame,
    recipe: &EditRecipe,
    output: (OutputSize, Option<OutputSharpening>),
) {
    for depth in [OutputBitDepth::Eight, OutputBitDepth::Sixteen] {
        let actual = gpu_export(gpu, frame, recipe, depth, output).expect("GPU export");
        let expected = cpu_export(frame, recipe, depth, output);
        let comparison = Comparison::exports(&actual.image, &expected);
        eprintln!("{}", comparison.report(name));
        comparison.assert_within(name, export(depth));
    }
}

#[test]
#[ignore = "requires a GPU adapter; local detail at full resolution against the CPU reference"]
fn exports_match_the_cpu() {
    let _guard = gpu_test_guard();
    let mut gpu = processors().export;
    let frame = noisy_frame(FIXTURE.0, FIXTURE.1, Orientation::Normal);
    for (name, recipe) in cases() {
        assert_acts(name, &frame, &recipe);
        assert_exports_match(&mut gpu, name, &frame, &recipe, FULL);
    }
}

#[test]
#[ignore = "requires a GPU adapter; local detail through optics, a rotated crop and the staged export"]
fn exports_with_optics_geometry_and_resizing_match_the_cpu() {
    let _guard = gpu_test_guard();
    let mut gpu = processors().export;
    let frame = noisy_frame(FIXTURE.0, FIXTURE.1, Orientation::Rotate90);
    let mut cropped = recipe_with(overlapping_layers());
    cropped.geometry.crop = Some(NormalizedCropRect {
        left: 0.08,
        top: 0.12,
        right: 0.8,
        bottom: 0.95,
    });
    let sharpening = OutputSharpening {
        medium: OutputMedium::Screen,
        strength: OutputSharpeningStrength::Standard,
    };
    let staged = (OutputSize::LongEdge { pixels: 130 }, Some(sharpening));
    for (size, output) in [("original", FULL), ("reduced", staged)] {
        assert_exports_match(&mut gpu, &format!("crop, {size}"), &frame, &cropped, output);
        let (frame, recipe) = with_optics(&frame, &cropped);
        let name = format!("optics and defringe, {size}");
        assert_exports_match(&mut gpu, &name, &frame, &recipe, output);
    }
}

/// Straightening samples between pixels. The CPU resamples the finished image, the GPU the camera
/// color of the photo and of its copies, so the two differ a little at strong detail.
#[test]
#[ignore = "requires a GPU adapter; local detail in a straightened export against the CPU reference"]
fn straightened_exports_stay_close_to_the_cpu() {
    let _guard = gpu_test_guard();
    let mut gpu = processors().export;
    let frame = noisy_frame(FIXTURE.0, FIXTURE.1, Orientation::Normal);
    let depth = OutputBitDepth::Eight;
    let mut recipe = recipe_with(overlapping_layers());
    recipe.geometry.straighten_degrees = 3.0;
    let actual = gpu_export(&mut gpu, &frame, &recipe, depth, FULL).expect("GPU export");
    let comparison = Comparison::exports(&actual.image, &cpu_export(&frame, &recipe, depth, FULL));
    eprintln!("{}", comparison.report("straightened"));
    comparison.assert_within("straightened", &EXPORT_STRAIGHTENED_8_BIT);
}

/// A copy blended in over the whole photo is the photo with that setting, sampled at the same
/// fractional positions. Comparing two GPU exports leaves out where the CPU resamples.
#[test]
#[ignore = "requires a GPU adapter; a straightened copy against the same global noise reduction"]
fn a_straightened_copy_matches_the_same_global_setting() {
    let _guard = gpu_test_guard();
    let mut gpu = processors().export;
    let frame = noisy_frame(FIXTURE.0, FIXTURE.1, Orientation::Normal);
    let depth = OutputBitDepth::Sixteen;
    let everywhere = MaskShape::Luminance(LuminanceRange {
        low: 0.0,
        high: 1.0,
        feather_low: 0.0,
        feather_high: 0.0,
    });
    let local = recipe_with(vec![detail_layer(everywhere, detail(0.6, 0.0, 0, 0.0))]);
    let mut global = recipe_with(Vec::new());
    global.noise_reduction.luminance = 0.6;
    let untouched = recipe_with(Vec::new());
    let [local, global, untouched] = [local, global, untouched].map(|mut recipe| {
        recipe.geometry.straighten_degrees = 3.0;
        gpu_export(&mut gpu, &frame, &recipe, depth, FULL)
            .expect("GPU export")
            .image
    });
    let change = Comparison::exports(&global, &untouched);
    change.assert("noise reduction must act", change.max() >= 2_048.0);
    let comparison = Comparison::exports(&local, &global);
    eprintln!("{}", comparison.report("local against global"));
    comparison.assert_within("local against global", &LOCAL_MATCHES_GLOBAL_DETAIL);
}

#[test]
#[ignore = "requires a GPU adapter; local detail in the fit preview against the CPU display"]
fn fit_previews_match_the_cpu() {
    let _guard = gpu_test_guard();
    let mut gpu = processors();
    let frame = noisy_frame(FIXTURE.0, FIXTURE.1, Orientation::Rotate90);
    // Three copies are fine at this size.
    let mut three = overlapping_layers();
    three.push(detail_layer(radial(), detail(0.0, 0.9, 0, 0.5)));
    let mut cases = cases();
    cases.push(("three copies", recipe_with(three)));
    let mut cases: Vec<_> = cases
        .into_iter()
        .map(|(name, recipe)| (name, frame.clone(), recipe))
        .collect();
    let (lens_frame, optics) = with_optics(&frame, &recipe_with(overlapping_layers()));
    cases.push(("optics and defringe", lens_frame, optics));
    for (name, frame, mut recipe) in cases {
        for max_long_edge in [180, FIXTURE.0] {
            let options = PreviewOptions {
                max_long_edge,
                ..Default::default()
            };
            let source = gpu.fit_source(&frame, &recipe, options);
            // A downstream edit keeps using the source and its copies.
            recipe.light.contrast = 0.2;
            assert!(source.matches_recipe(&recipe));
            let expected = CpuPipeline::default()
                .render_preview(&frame, &recipe, options)
                .expect("CPU preview");
            let label = format!("{name} at {max_long_edge}");
            let actual = gpu.fit_display(&source, &recipe);
            let comparison = Comparison::display(&actual, expected.image.data());
            eprintln!("{}", comparison.report(&label));
            comparison.assert_within(&label, &DISPLAY);
        }
    }
}

#[test]
#[ignore = "requires a GPU adapter; Source 1:1 with local detail against the CPU display"]
fn source_one_to_one_matches_the_cpu() {
    let _guard = gpu_test_guard();
    let mut gpu = processors();
    let frame = noisy_frame(FIXTURE.0, FIXTURE.1, Orientation::Normal);
    let token = CancellationToken::new();
    let recipe = recipe_with(overlapping_layers());
    for (name, (frame, recipe)) in [
        ("plain", (frame.clone(), recipe.clone())),
        ("optics", with_optics(&frame, &recipe)),
    ] {
        let (cpu, options) = (CpuPipeline::default(), RenderOptions::default());
        let (full, _) = (gpu.export)
            .develop_full_source(&cpu, &frame, &recipe, options, &token)
            .expect("full source");
        let shown = (gpu.export.processor)
            .render_spatial_full(&full, &recipe, options.output_policy, None)
            .expect("Source 1:1");
        let shown = (gpu.export.processor)
            .readback_display(&shown)
            .expect("readback");
        let expected = cpu
            .render_source_scale_preview(&frame, &recipe, options, &token)
            .expect("CPU Source 1:1");
        let comparison = Comparison::display(&shown, expected.image.data());
        eprintln!("{}", comparison.report(name));
        comparison.assert_within(name, &DISPLAY);
    }
}

#[test]
#[ignore = "requires a GPU adapter; which recipes a source with copies can render"]
fn a_source_serves_the_recipes_whose_copies_it_holds() {
    let _guard = gpu_test_guard();
    let mut gpu = processors();
    let frame = noisy_frame(FIXTURE.0, FIXTURE.1, Orientation::Normal);
    let recipe = recipe_with(overlapping_layers());
    let options = PreviewOptions::default();
    let source = gpu.fit_source(&frame, &recipe, options);

    // Without the layer of the first copy, and with the layers in another order, the shader's
    // copy indices differ from the order the source holds them in.
    let mut last_only = recipe.clone();
    last_only.local.layers.drain(..2);
    let mut reversed = recipe.clone();
    reversed.local.layers.reverse();
    for (name, recipe) in [("last only", last_only), ("reversed", reversed)] {
        assert!(source.matches_recipe(&recipe), "{name}");
        let expected = CpuPipeline::default()
            .render_preview(&frame, &recipe, options)
            .expect("CPU preview");
        Comparison::display(&gpu.fit_display(&source, &recipe), expected.image.data())
            .assert_within(name, &DISPLAY);
    }

    let mut other = recipe;
    other.local.layers[0].settings.detail.luminance_noise = 0.3;
    assert!(!source.matches_recipe(&other));
    let error = (gpu.preview)
        .render(&source, &other, OutputPolicy::ClipToSrgb, None)
        .expect_err("the copy is missing");
    assert!(
        matches!(error, GpuPreviewError::BaseMismatch { .. }),
        "{error}"
    );
}

#[test]
#[ignore = "requires a GPU adapter; a third copy at full resolution is a routing answer"]
fn three_copies_at_full_resolution_are_left_to_the_cpu() {
    let _guard = gpu_test_guard();
    let mut gpu = processors().export;
    let frame = noisy_frame(FIXTURE.0, FIXTURE.1, Orientation::Normal);
    let mut layers = overlapping_layers();
    let two = recipe_with(layers.clone());
    layers.push(detail_layer(radial(), detail(0.0, 0.9, 0, 0.5)));
    let three = recipe_with(layers);
    let depth = OutputBitDepth::Eight;
    let error = gpu_export(&mut gpu, &frame, &three, depth, FULL)
        .map(|_| ())
        .expect_err("three copies");
    assert!(error.is_routing(), "{error}");
    gpu_export(&mut gpu, &frame, &two, depth, FULL).expect("the processor is still usable");
}
