//! Which edits of a recipe with **Local detail** develop which of its images again.
use rohditor_edit::{LinearGradient, LocalSettings, MaskComponent, MaskLayer, MaskMode, MaskPoint};
use rohditor_edit::{LocalDetail, MaskShape};

use super::super::sensor_tests::{prepare, setup};
use super::super::*;

/// Uploading the mosaic of the fixture: what demosaicing it takes.
const DEMOSAIC: u64 = 13 * 9 * 2;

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
    let (mut cache, frame, _guard) = setup();
    let mut recipe = recipe();
    let uploaded = |cache: &mut SpatialCache, recipe: &EditRecipe| {
        let metrics = prepare(cache, &frame, recipe, options());
        assert!(metrics.sensor_gpu);
        metrics.uploaded_bytes
    };
    let kept = |cache: &SpatialCache| {
        (cache.detail_images.iter())
            .map(|image| image.key.clone())
            .collect::<Vec<_>>()
    };
    let developed = |cache: &SpatialCache, before: &[DemosaicedBaseKey]| {
        (kept(cache).iter())
            .filter(|key| !before.contains(key))
            .count()
    };
    assert_eq!(uploaded(&mut cache, &recipe), DEMOSAIC, "once for all");
    let mut before = kept(&cache);
    assert_eq!(before.len(), 3);

    edit_above(&mut recipe);
    assert_eq!(uploaded(&mut cache, &recipe), 0);
    assert_eq!(developed(&cache, &before), 0);
    for strength in [0.6, 0.7] {
        recipe.local.layers[0].settings.detail.luminance_noise = strength;
        assert_eq!(uploaded(&mut cache, &recipe), 0);
        assert_eq!(developed(&cache, &before), 1);
        before = kept(&cache);
        assert_eq!(before.len(), 3, "the old copies are dropped");
    }

    // Local settings add to the global ones, so a global slider changes every image.
    recipe.noise_reduction.chroma = 0.4;
    assert_eq!(uploaded(&mut cache, &recipe), 0);
    assert_eq!(developed(&cache, &before), 3);
    // Only the demosaiced image stays at full size, as only the last image did without it.
    assert!(cache.demosaiced.is_kept() && cache.sensor_source.is_none());

    // Defringe runs after the detail stage, but on the planes that were given up.
    recipe.defringe.purple_amount = 1.0;
    assert_eq!(uploaded(&mut cache, &recipe), 0);

    // The highlights are handled before the demosaic.
    recipe.raw.highlights.method = rohditor_edit::HighlightMethod::Off;
    assert_eq!(uploaded(&mut cache, &recipe), DEMOSAIC);

    recipe.local.layers.clear();
    uploaded(&mut cache, &recipe);
    assert!(cache.detail_images.is_empty() && !cache.demosaiced.is_kept());
}

/// A photo whose planes take most of the memory that developing it needs.
fn larger_frame(frame: &RawFrame) -> RawFrame {
    let (width, height) = (901, 701);
    let mut frame = frame.clone();
    frame.info.width = width;
    frame.info.height = height;
    frame.info.active_area = None;
    frame.info.crop_area = None;
    frame.row_stride = width;
    frame.mosaic = (0..width * height)
        .map(|index| (1_000 + (index * 137 + (index / width) * 503) % 50_000) as u16)
        .collect::<Vec<_>>()
        .into();
    frame
}

#[test]
#[ignore = "requires a GPU adapter; local detail with and without room for the demosaiced image"]
fn the_demosaiced_image_gives_way_when_memory_is_short() {
    let (mut cache, frame, _guard) = setup();
    let frame = larger_frame(&frame);
    let demosaic = frame.mosaic.len() as u64 * 2;
    let planes = frame.mosaic.len() as u64 * 12;
    let mut options = options();
    options.render.demosaic = DemosaicAlgorithm::Bilinear;
    options.max_long_edge = 400;
    let mut recipe = recipe();
    recipe.local.layers.truncate(1);
    let mut step = |cache: &mut SpatialCache, strength: f32| {
        recipe.local.layers[0].settings.detail.luminance_noise = strength;
        let metrics = prepare(cache, &frame, &recipe, options);
        assert!(metrics.sensor_gpu, "{:?}", cache.recovery);
        assert_eq!(cache.detail_images.len(), 2);
        metrics.uploaded_bytes
    };
    let reserved = || rohditor_gpu::gpu_memory_reservations().current_bytes;

    // The photo has no detail settings: it is the demosaiced image that its copy starts from.
    assert_eq!(step(&mut cache, 0.3), demosaic);
    assert!(cache.demosaiced.is_kept());
    let resident = reserved();
    let sensor = |cache: &mut SpatialCache, bytes| {
        cache.sensor.as_mut().expect("sensor").set_budget(bytes);
    };
    // Not enough for a second set of planes.
    sensor(&mut cache, resident + planes * 3 / 4);
    assert_eq!(step(&mut cache, 0.4), demosaic, "developed as without it");
    assert!(!cache.demosaiced.is_kept());

    // With room again, a step demosaics once more and the next ones do not.
    sensor(&mut cache, u64::MAX);
    assert_eq!(step(&mut cache, 0.5), demosaic);
    assert_eq!(step(&mut cache, 0.6), 0);
    assert_eq!(
        reserved(),
        resident,
        "it takes no more memory than the planes of the last image did"
    );

    // The copy is developed next to the demosaiced image, but there is no room to reduce it.
    let spatial = |cache: &mut SpatialCache, bytes| {
        cache.gpu.as_mut().expect("spatial").set_budget(bytes);
    };
    spatial(&mut cache, resident + planes / 2);
    assert_eq!(step(&mut cache, 0.7), 0);
    assert!(!cache.demosaiced.is_kept());
}

#[test]
#[ignore = "requires a GPU adapter; when the noise of the photo is measured again"]
fn the_noise_is_kept_until_the_demosaiced_image_changes() {
    let (mut cache, frame, _guard) = setup();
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
    let (mut cache, frame, _guard) = setup();
    let full = |cache: &mut SpatialCache, recipe: &EditRecipe| {
        full(cache, &frame, recipe).map(|(_, _, metrics)| {
            assert!(metrics.sensor_gpu);
            metrics.uploaded_bytes
        })
    };
    let mut recipe = recipe();
    assert_eq!(full(&mut cache, &recipe).expect("1:1"), DEMOSAIC);
    edit_above(&mut recipe);
    assert_eq!(full(&mut cache, &recipe).expect("1:1"), 0);
    recipe.local.layers[1].settings.detail.false_color_steps = 3;
    assert_eq!(full(&mut cache, &recipe).expect("1:1"), 0);
    // The images are the planes here, so all of them stay.
    assert!(cache.demosaiced.is_kept() && cache.detail_images.len() == 3);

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
