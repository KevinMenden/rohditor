//! CPU/GPU parity of texture, clarity and dehaze on every render path.
//!
//! The fixture is larger than one haze grid cell per pixel, one develop band and one blur band,
//! so that a seam between any of them shows.

use rohditor_core::{
    CancellationToken, CpuPipeline, DitherMode, ExportColorSpace, ExportImage, OutputBitDepth,
    OutputMedium, OutputSharpening, OutputSharpeningStrength, OutputSize, RenderOptions,
};
use rohditor_edit::{EditRecipe, LocalSettings, MaskMode, NormalizedCropRect, PresenceAdjustments};
use rohditor_image::Orientation;
use rohditor_raw::RawFrame;

use super::PresenceSliders;
use crate::export::tests::processor;
use crate::masks::test_recipes::{
    brush, colored_frame, component, layer, luminance, with_unique_ids,
};
use crate::preview::test_support::{gpu_test_guard, standard_dynamic_recipe};
use crate::test_support::Comparison;
use crate::test_support::tolerances::{DISPLAY, EXPORT_16_BIT};
use crate::{GpuExportProcessor, GpuPreviewUpload};

const FIXTURE: (usize, usize) = (700, 390);

fn frame(orientation: Orientation) -> RawFrame {
    colored_frame(FIXTURE.0, FIXTURE.1, orientation)
}

fn presence(texture: f32, clarity: f32, dehaze: f32) -> PresenceAdjustments {
    PresenceAdjustments {
        texture,
        clarity,
        dehaze,
    }
}

fn with_presence(presence: PresenceAdjustments) -> EditRecipe {
    let mut recipe = standard_dynamic_recipe();
    recipe.presence = presence;
    recipe
}

/// A brush layer that sets all three sliders, and a range layer that takes back some of the
/// global clarity.
fn with_masks(presence_of_global: PresenceAdjustments) -> EditRecipe {
    let mut recipe = with_presence(presence_of_global);
    let settings = |presence| LocalSettings {
        presence,
        ..LocalSettings::default()
    };
    recipe.local.layers = with_unique_ids(vec![
        layer(
            vec![component(MaskMode::Add, false, brush(0.0))],
            settings(presence(0.7, -0.6, 0.5)),
        ),
        layer(
            vec![component(MaskMode::Add, false, luminance())],
            settings(presence(0.0, -0.4, -0.3)),
        ),
    ]);
    recipe
}

fn recipes() -> Vec<(&'static str, EditRecipe)> {
    vec![
        ("texture", with_presence(presence(0.9, 0.0, 0.0))),
        ("softer texture", with_presence(presence(-0.8, 0.0, 0.0))),
        ("clarity", with_presence(presence(0.0, 0.8, 0.0))),
        ("softer clarity", with_presence(presence(0.0, -1.0, 0.0))),
        ("dehaze", with_presence(presence(0.0, 0.0, 0.8))),
        ("haze", with_presence(presence(0.0, 0.0, -0.6))),
        ("all three", with_presence(presence(0.6, 0.5, 0.4))),
        ("masks alone", with_masks(presence(0.0, 0.0, 0.0))),
        ("masks and global", with_masks(presence(-0.3, 0.6, 0.3))),
    ]
}

fn cpu_export(
    frame: &RawFrame,
    recipe: &EditRecipe,
    depth: OutputBitDepth,
    size: OutputSize,
    sharpening: Option<OutputSharpening>,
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

fn gpu_export(
    gpu: &mut GpuExportProcessor,
    frame: &RawFrame,
    recipe: &EditRecipe,
    depth: OutputBitDepth,
    size: OutputSize,
    sharpening: Option<OutputSharpening>,
) -> ExportImage {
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
    .expect("GPU export")
    .image
}

#[test]
fn the_shader_bits_follow_the_sliders_that_do_something() {
    let bits = |recipe: &EditRecipe| PresenceSliders::of(recipe).bits();
    assert_eq!(bits(&with_presence(presence(0.0, 0.0, 0.0))), 0);
    assert_eq!(bits(&with_presence(presence(0.1, 0.0, 0.0))), 1);
    assert_eq!(bits(&with_presence(presence(0.0, -0.1, 0.0))), 2);
    assert_eq!(bits(&with_presence(presence(0.0, 0.0, 0.1))), 4);
    let mut masks = with_masks(presence(0.0, 0.0, 0.0));
    assert_eq!(bits(&masks), 7);
    masks.local.layers[0].enabled = false;
    assert_eq!(bits(&masks), 6);
}

/// The prepared path starts from the CPU's own reconstruction, so only the color pass and
/// presence can differ. The fit preview renders the same source through its own passes.
#[test]
#[ignore = "requires a GPU adapter; presence on a prepared source against the CPU reference"]
fn presence_matches_the_cpu_in_a_prepared_export_and_the_fit_preview() {
    let _guard = gpu_test_guard();
    let mut gpu = processor(false).expect("export device");
    let cpu = CpuPipeline::default();
    let token = CancellationToken::new();
    let options = RenderOptions::default();
    let depth = OutputBitDepth::Sixteen;
    let frame = frame(Orientation::Normal);
    let plain = cpu_export(
        &frame,
        &standard_dynamic_recipe(),
        depth,
        OutputSize::Original,
        None,
    );
    for (name, recipe) in recipes() {
        let prepared = cpu
            .prepare_export_source(&frame, &recipe, options, &token)
            .expect("prepared source");
        let expected = cpu_export(&frame, &recipe, depth, OutputSize::Original, None);
        let effect = Comparison::exports(&expected, &plain);
        assert!(effect.max() > 1000.0, "{}", effect.report(name));

        let exported = gpu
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
        let comparison = Comparison::exports(&exported.image, &expected);
        eprintln!("{}", comparison.report(name));
        comparison.assert_within(name, &EXPORT_16_BIT);

        let upload =
            GpuPreviewUpload::from_reconstructed_preview_for_recipe(&prepared, &recipe, &token)
                .expect("upload");
        let preview = &gpu.processor;
        let source = preview.upload_prepared(upload).expect("source");
        let shown = preview
            .render(&source, &recipe, options.output_policy, None)
            .expect("fit preview");
        let shown = preview.readback_display(&shown).expect("readback");
        let ExportImage::Rgb8(expected) = cpu_export(
            &frame,
            &recipe,
            OutputBitDepth::Eight,
            OutputSize::Original,
            None,
        ) else {
            unreachable!("an 8-bit export has 8-bit samples")
        };
        Comparison::display(&shown, expected.data())
            .assert_within(format!("fit preview, {name}"), &DISPLAY);
    }
}

#[test]
#[ignore = "requires a GPU adapter; presence from the resident planes against the CPU reference"]
fn presence_matches_the_cpu_on_every_full_resolution_path() {
    let _guard = gpu_test_guard();
    let mut gpu = processor(false).expect("export device");
    let depth = OutputBitDepth::Sixteen;
    let sharpened = Some(OutputSharpening {
        medium: OutputMedium::Screen,
        strength: OutputSharpeningStrength::Standard,
    });
    let frame = frame(Orientation::Rotate90);
    let mut recipe = with_masks(presence(0.5, 0.6, 0.4));
    // Presence sees the whole frame, so a crop must not change what is left of it.
    recipe.geometry.crop = Some(NormalizedCropRect {
        left: 0.08,
        top: 0.12,
        right: 0.8,
        bottom: 0.95,
    });
    for (name, size, sharpening) in [
        ("full", OutputSize::Original, None),
        ("reduced", OutputSize::LongEdge { pixels: 230 }, None),
        ("sharpened", OutputSize::Original, sharpened),
    ] {
        let expected = cpu_export(&frame, &recipe, depth, size, sharpening);
        let actual = gpu_export(&mut gpu, &frame, &recipe, depth, size, sharpening);
        let comparison = Comparison::exports(&actual, &expected);
        eprintln!("{}", comparison.report(name));
        comparison.assert_within(name, &EXPORT_16_BIT);
    }

    let cpu = CpuPipeline::default();
    let options = RenderOptions::default();
    let token = CancellationToken::new();
    let (full, _) = gpu
        .develop_full_source(&cpu, &frame, &recipe, options, &token)
        .expect("resident source");
    let shown = gpu
        .processor
        .render_spatial_full(&full, &recipe, options.output_policy, None)
        .expect("Source 1:1");
    let shown = gpu.processor.readback_display(&shown).expect("readback");
    let ExportImage::Rgb8(expected) = cpu_export(
        &frame,
        &recipe,
        OutputBitDepth::Eight,
        OutputSize::Original,
        None,
    ) else {
        unreachable!("an 8-bit export has 8-bit samples")
    };
    Comparison::display(&shown, expected.data()).assert_within("Source 1:1", &DISPLAY);
}

/// Straightening samples between pixels. The CPU resamples the finished image, the GPU the
/// camera color and the blurred planes, so the two differ a little at strong detail.
#[test]
#[ignore = "requires a GPU adapter; presence in a straightened export against the CPU reference"]
fn presence_follows_a_straightened_photo() {
    let _guard = gpu_test_guard();
    let mut gpu = processor(false).expect("export device");
    let frame = frame(Orientation::Normal);
    let depth = OutputBitDepth::Eight;
    let difference = |gpu: &mut GpuExportProcessor, presence| {
        let mut recipe = with_presence(presence);
        recipe.geometry.straighten_degrees = 3.0;
        let expected = cpu_export(&frame, &recipe, depth, OutputSize::Original, None);
        let actual = gpu_export(gpu, &frame, &recipe, depth, OutputSize::Original, None);
        Comparison::exports(&actual, &expected)
    };
    let without = difference(&mut gpu, presence(0.0, 0.0, 0.0));
    let with = difference(&mut gpu, presence(0.6, 0.6, 0.5));
    eprintln!("{}\n{}", without.report("without"), with.report("with"));
    with.assert("straightened", with.mean() < without.mean() + 0.5);
}

#[test]
#[ignore = "requires a GPU adapter; a cancelled 1:1 render stops while it prepares presence"]
fn preparing_presence_honours_cancellation() {
    let _guard = gpu_test_guard();
    let mut gpu = processor(false).expect("export device");
    let token = CancellationToken::new();
    let recipe = with_presence(presence(0.0, 0.5, 0.0));
    let (full, _) = gpu
        .develop_full_source(
            &CpuPipeline::default(),
            &frame(Orientation::Normal),
            &recipe,
            RenderOptions::default(),
            &token,
        )
        .expect("resident source");
    token.cancel();
    let result = gpu.processor.prepare_presence(
        super::PresenceSource::Full(full.images_for(&recipe).expect("no copies")),
        (FIXTURE.0 as u32, FIXTURE.1 as u32),
        &recipe,
        &[],
        &gpu.processor.refined_masks.empty,
        &token,
    );
    assert!(matches!(result, Err(crate::GpuPreviewError::Cancelled)));
}
