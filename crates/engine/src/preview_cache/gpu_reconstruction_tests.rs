use rohditor_edit::{
    HighlightMethod, LocalDetail, LocalSettings, MaskLayer, MaskPoint, RetouchMode, RetouchSpot,
};

use std::sync::MutexGuard;

use super::super::super::PreviewCache;
use super::super::sensor_tests;
use super::*;

const OPTIONS: PreviewOptions = PreviewOptions {
    render: rohditor_core::RenderOptions {
        raw_crop_policy: rohditor_core::RawCropPolicy::Recommended,
        demosaic: rohditor_demosaic::DemosaicAlgorithm::Rcd,
        output_policy: rohditor_core::OutputPolicy::ClipToSrgb,
    },
    max_long_edge: 7,
};

/// Bind the guard first, see [`sensor_tests::setup`].
fn setup() -> (MutexGuard<'static, ()>, PreviewCache, RawFrame) {
    let (guard, spatial, frame) = sensor_tests::setup();
    let cache = PreviewCache {
        spatial,
        ..PreviewCache::default()
    };
    (guard, cache, frame)
}

fn prepare_on_gpu(
    cache: &mut PreviewCache,
    frame: &RawFrame,
    recipe: &EditRecipe,
) -> rohditor_gpu::SpatialMetrics {
    sensor_tests::prepare(&mut cache.spatial, frame, recipe, OPTIONS)
}

/// What a tool gets for `recipe`.
fn tool_reads(
    cache: &mut PreviewCache,
    frame: &RawFrame,
    recipe: &EditRecipe,
) -> ReconstructedPreview {
    let keys = PreviewCacheKeys::new(1, frame, recipe, OPTIONS);
    let token = CancellationToken::new();
    cache
        .prepare_spatial(
            &CpuPipeline::default(),
            frame,
            recipe,
            OPTIONS,
            &keys,
            false,
            &token,
        )
        .expect("reconstruction")
}

/// Whether the CPU developed the photo: it then keeps the camera source.
fn cpu_developed(cache: &PreviewCache) -> bool {
    cache.spatial.source.is_some()
}

fn assert_like_the_cpu(actual: &ReconstructedPreview, frame: &RawFrame, recipe: &EditRecipe) {
    let expected = CpuPipeline::default()
        .prepare_preview_reconstruction(frame, recipe, OPTIONS, &CancellationToken::new())
        .expect("CPU reference");
    let (actual_image, expected_image) = (actual.image(), expected.image());
    assert_eq!(
        (actual_image.width(), actual_image.height()),
        (expected_image.width(), expected_image.height())
    );
    assert_eq!(actual_image.space(), expected_image.space());
    for (index, (actual, expected)) in actual_image
        .data()
        .iter()
        .zip(expected_image.data())
        .enumerate()
    {
        // The reconstruction tolerance of the GPU tests, with room for the detail stage.
        let tolerance = 1.0e-4 * (1.0 + expected.abs());
        assert!(
            (actual - expected).abs() <= tolerance,
            "sample {index}: {actual} instead of {expected}"
        );
    }
    // The stages after it, and the caches, check these.
    assert_eq!(actual.source_orientation(), expected.source_orientation());
    assert_eq!(actual.calibration(), expected.calibration());
    assert_eq!(actual.optics_provenance(), expected.optics_provenance());
    assert!(actual.matches_capture_recipe(recipe));
    assert!(actual.matches_highlight_recipe(recipe));
}

#[test]
#[ignore = "requires a GPU adapter; a tool reads the photo the GPU developed"]
fn a_tool_reads_what_the_gpu_developed_instead_of_developing_on_the_cpu() {
    let (_guard, mut cache, frame) = setup();
    let plain = EditRecipe::default();
    let mut detail = EditRecipe::default();
    detail.raw.highlights.method = HighlightMethod::Off;
    detail.capture_sharpening.enabled = true;
    detail.defringe.purple_amount = 0.6;
    // The CPU applies the spots to the camera-native pixels, so they must not be in there yet.
    let mut retouched = EditRecipe::default();
    retouched.retouch.spots.push(RetouchSpot {
        mode: RetouchMode::Heal,
        points: vec![MaskPoint { x: 0.3, y: 0.5 }],
        radius: 0.1,
        feather: 0.5,
        opacity: 1.0,
        source_offset: MaskPoint { x: 0.3, y: 0.0 },
    });
    for recipe in [plain, detail, retouched] {
        assert!(prepare_on_gpu(&mut cache, &frame, &recipe).sensor_gpu);
        let read = tool_reads(&mut cache, &frame, &recipe);
        assert!(!cpu_developed(&cache));
        assert_like_the_cpu(&read, &frame, &recipe);
        let next = prepare_on_gpu(&mut cache, &frame, &recipe);
        assert_eq!(next.uploaded_bytes, 0, "the GPU keeps what it developed");
    }
}

#[test]
#[ignore = "requires a GPU adapter; the camera planes of Source 1:1 serve a tool"]
fn a_tool_reads_the_photo_from_the_planes_of_source_one_to_one() {
    let (_guard, mut cache, frame) = setup();
    let recipe = EditRecipe::default();
    let options = PreviewOptions {
        max_long_edge: usize::MAX,
        ..OPTIONS
    };
    let keys = PreviewCacheKeys::new(1, &frame, &recipe, options);
    let token = CancellationToken::new();
    cache
        .prepare_gpu_full(
            &CpuPipeline::default(),
            &frame,
            &recipe,
            options,
            &keys,
            &token,
        )
        .expect("Source 1:1");
    let read = tool_reads(&mut cache, &frame, &recipe);
    assert!(!cpu_developed(&cache));
    assert_like_the_cpu(&read, &frame, &recipe);
}

#[test]
#[ignore = "requires a GPU adapter; what the GPU cannot serve is developed on the CPU"]
fn the_cpu_develops_what_the_gpu_does_not_have() {
    let (_guard, mut cache, frame) = setup();
    let recipe = EditRecipe::default();
    let gpu_photo = |cache: &mut PreviewCache| {
        cache.spatial.clear_images();
        prepare_on_gpu(cache, &frame, &recipe);
        assert!(!cpu_developed(cache));
    };

    gpu_photo(&mut cache);
    let mut sharpened = recipe.clone();
    sharpened.capture_sharpening.enabled = true;
    let read = tool_reads(&mut cache, &frame, &sharpened);
    assert!(cpu_developed(&cache), "other detail settings");
    assert_like_the_cpu(&read, &frame, &sharpened);

    // The copies of the mask layers are made from the CPU's camera source.
    gpu_photo(&mut cache);
    let mut local = recipe.clone();
    local.local.layers.push(MaskLayer {
        refine: Default::default(),
        id: 0,
        name: String::new(),
        enabled: true,
        opacity: 1.0,
        components: vec![rohditor_edit::MaskComponent {
            mode: rohditor_edit::MaskMode::Add,
            invert: false,
            shape: rohditor_edit::MaskShape::Linear(rohditor_edit::LinearGradient {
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
    tool_reads(&mut cache, &frame, &local);
    assert!(cpu_developed(&cache), "local detail");

    // CPU previews are the reference, so they never show the GPU's pixels.
    gpu_photo(&mut cache);
    cache.select_cpu();
    tool_reads(&mut cache, &frame, &recipe);
    assert!(cpu_developed(&cache), "previews moved to the CPU");
}
