//! Which edits of a recipe with **Local detail** develop which of its images again.
use rohditor_edit::{LinearGradient, LocalSettings, MaskComponent, MaskLayer, MaskMode, MaskPoint};
use rohditor_edit::{LocalDetail, MaskShape};

use super::super::sensor_tests::{prepare, setup};
use super::super::*;

/// Uploading the mosaic of the fixture: what developing one image takes.
const ONE_IMAGE: u64 = 13 * 9 * 2;

fn layer(id: u32, detail: LocalDetail) -> MaskLayer {
    MaskLayer {
        id,
        name: String::new(),
        enabled: true,
        opacity: 1.0,
        components: vec![MaskComponent {
            mode: MaskMode::Add,
            invert: false,
            shape: MaskShape::Linear(LinearGradient {
                start: MaskPoint { x: 0.2, y: 0.5 },
                end: MaskPoint { x: 0.8, y: 0.5 },
            }),
        }],
        refine: Default::default(),
        settings: LocalSettings {
            detail,
            ..LocalSettings::default()
        },
    }
}

/// One layer reduces noise, the other suppresses moiré: two copies.
pub(crate) fn recipe() -> EditRecipe {
    let mut recipe = EditRecipe::default();
    let noise = LocalDetail {
        luminance_noise: 0.5,
        ..LocalDetail::default()
    };
    let moire = LocalDetail {
        false_color_steps: 2,
        ..LocalDetail::default()
    };
    recipe.local.layers = vec![layer(1, noise), layer(2, moire)];
    recipe
}

fn options() -> PreviewOptions {
    PreviewOptions {
        max_long_edge: 7,
        ..PreviewOptions::default()
    }
}

/// Source 1:1 of `recipe`: its source and frame. The render refuses a source that lacks a copy.
pub(crate) fn full(
    cache: &mut SpatialCache,
    frame: &RawFrame,
    recipe: &EditRecipe,
) -> Result<(GpuSpatialFullSource, GpuPreviewFrame, SpatialMetrics), GpuPreviewError> {
    let cpu = CpuPipeline::default();
    let token = CancellationToken::new();
    let options = PreviewOptions {
        max_long_edge: frame.info.width.max(frame.info.height),
        ..PreviewOptions::default()
    };
    let keys = PreviewCacheKeys::new(1, frame, recipe, options);
    let (source, metrics) = cache.prepare_gpu_full(&cpu, frame, recipe, options, &keys, &token)?;
    let policy = options.render.output_policy;
    let displayed = cache.render_gpu_full(&cpu, &source, recipe, policy, &token)?;
    Ok((source, displayed, metrics))
}

/// Edits of the masks and colors above the developed images.
fn edit_above(recipe: &mut EditRecipe) {
    recipe.light.exposure_ev += 0.25;
    recipe.local.layers[0].opacity *= 0.5;
    recipe.local.layers[1].components[0].invert ^= true;
}

#[test]
#[ignore = "requires a GPU adapter; which edits develop local detail copies for the fit preview"]
fn the_fit_preview_develops_only_the_copy_that_changed() {
    let (mut cache, frame) = setup();
    let mut recipe = recipe();
    let uploaded = |cache: &mut SpatialCache, recipe: &EditRecipe| {
        let metrics = prepare(cache, &frame, recipe, options());
        assert!(metrics.sensor_gpu);
        metrics.uploaded_bytes
    };
    assert_eq!(uploaded(&mut cache, &recipe), 3 * ONE_IMAGE);

    edit_above(&mut recipe);
    assert_eq!(uploaded(&mut cache, &recipe), 0);
    recipe.local.layers[0].settings.detail.luminance_noise = 0.6;
    assert_eq!(uploaded(&mut cache, &recipe), ONE_IMAGE);
    recipe.local.layers[0].settings.detail.luminance_noise = 0.7;
    assert_eq!(uploaded(&mut cache, &recipe), ONE_IMAGE);
    assert_eq!(cache.detail_images.len(), 3, "the old copies are dropped");

    // Local settings add to the global ones, so a global slider changes every image.
    recipe.noise_reduction.chroma = 0.4;
    assert_eq!(uploaded(&mut cache, &recipe), 3 * ONE_IMAGE);

    // Defringe runs after the detail stage: the resident planes serve one image.
    recipe.defringe.purple_amount = 1.0;
    assert_eq!(uploaded(&mut cache, &recipe), 2 * ONE_IMAGE);

    recipe.local.layers.clear();
    uploaded(&mut cache, &recipe);
    assert!(cache.detail_images.is_empty());
}

#[test]
#[ignore = "requires a GPU adapter; when the noise of the photo is measured again"]
fn the_noise_is_kept_until_the_demosaiced_image_changes() {
    let (mut cache, frame) = setup();
    let mut recipe = recipe();
    prepare(&mut cache, &frame, &recipe, options());
    assert!(cache.sensor_noise.is_measured());

    // Nothing here reduces noise, so a dropped measurement would not come back.
    recipe.local.layers.remove(0);
    recipe.local.layers[0].settings.detail.false_color_steps = 4;
    prepare(&mut cache, &frame, &recipe, options());
    assert!(cache.sensor_noise.is_measured());

    let mut other = options();
    other.render.demosaic = DemosaicAlgorithm::Rcd;
    prepare(&mut cache, &frame, &recipe, other);
    assert!(!cache.sensor_noise.is_measured());
}

#[test]
#[ignore = "requires a GPU adapter; which edits develop local detail copies for Source 1:1"]
fn source_one_to_one_develops_only_the_copy_that_changed() {
    let (mut cache, frame) = setup();
    let full = |cache: &mut SpatialCache, recipe: &EditRecipe| {
        full(cache, &frame, recipe).map(|(_, _, metrics)| {
            assert!(metrics.sensor_gpu);
            metrics.uploaded_bytes
        })
    };
    let mut recipe = recipe();
    assert_eq!(full(&mut cache, &recipe).expect("1:1"), 3 * ONE_IMAGE);
    edit_above(&mut recipe);
    assert_eq!(full(&mut cache, &recipe).expect("1:1"), 0);
    recipe.local.layers[1].settings.detail.false_color_steps = 3;
    assert_eq!(full(&mut cache, &recipe).expect("1:1"), ONE_IMAGE);

    // The fit preview is another set of images.
    prepare(&mut cache, &frame, &recipe, options());
    assert!(
        (cache.detail_images.iter()).all(|kept| !kept.image.is_full_resolution()),
        "the full-resolution planes make room"
    );

    let sharper = LocalDetail {
        sharpening: 0.5,
        ..LocalDetail::default()
    };
    recipe.local.layers.push(layer(3, sharper));
    let error = full(&mut cache, &recipe).expect_err("three copies do not fit the shader");
    assert!(error.is_routing(), "{error}");
    assert!(cache.detail_images.is_empty() && cache.sensor.is_some());
}
