use rohditor_core::{
    CancellationToken, CpuPipeline, PreviewOptions, RawCropPolicy, RenderOptions,
    SensorCameraMetadata,
};
use rohditor_demosaic::DemosaicAlgorithm;
use rohditor_edit::{EditRecipe, HighlightMethod, WhiteBalance};
use rohditor_raw::RawFrame;

use super::demosaic_tests::{frame, readback_planes};
use super::tests::processor;
use super::{GpuSensorNoise, GpuSensorProcessor};
use crate::GpuPreviewError;

fn options(demosaic: DemosaicAlgorithm) -> PreviewOptions {
    PreviewOptions {
        render: RenderOptions {
            raw_crop_policy: RawCropPolicy::Recommended,
            demosaic,
            ..RenderOptions::default()
        },
        ..PreviewOptions::default()
    }
}

/// The photo with luminance and chroma noise reduction at these strengths.
fn recipe(luminance: f32, chroma: f32) -> EditRecipe {
    let mut recipe = EditRecipe::default();
    recipe.noise_reduction.luminance = luminance;
    recipe.noise_reduction.chroma = chroma;
    recipe
}

#[test]
fn the_noise_is_kept_for_the_same_camera_image_only() {
    let photo = frame("GRBG", 61, 47, 6);
    let warm = |mut recipe: EditRecipe| {
        recipe.color.white_balance = WhiteBalance::ManualMultipliers {
            red: 1.7,
            green: 1.0,
            blue: 1.1,
        };
        recipe
    };
    let clip = |mut recipe: EditRecipe| {
        recipe.raw.highlights.method = HighlightMethod::Clip;
        recipe
    };
    let (rcd, amaze) = (DemosaicAlgorithm::Rcd, DemosaicAlgorithm::Amaze);
    let plain = recipe(0.3, 0.0);
    // Same values, but not the same photo.
    let mut another = photo.clone();
    another.mosaic = photo.mosaic.to_vec().into();

    type Case<'a> = (&'a str, &'a RawFrame, EditRecipe, DemosaicAlgorithm, bool);
    let cases: [Case<'_>; 6] = [
        ("detail settings", &photo, recipe(0.8, 0.5), rcd, true),
        ("white balance", &photo, warm(plain.clone()), rcd, true),
        ("demosaic", &photo, plain.clone(), amaze, false),
        ("highlights", &photo, clip(plain.clone()), rcd, false),
        ("photo", &another, plain.clone(), rcd, false),
        ("nothing", &photo, plain.clone(), rcd, true),
    ];
    for (name, frame, recipe, demosaic, kept) in cases {
        let source = |frame, recipe, demosaic| {
            SensorCameraMetadata::new(frame, recipe, options(demosaic)).expect("metadata")
        };
        let mut noise = GpuSensorNoise::default();
        let slot = noise.slot(&source(&photo, &plain, rcd));
        slot.set(None).expect("empty slot");
        noise.slot(&source(frame, &recipe, demosaic));
        assert_eq!(noise.is_measured(), kept, "{name}");
    }
}

#[test]
fn a_failed_development_leaves_no_measurement_but_keeps_an_earlier_one() {
    let photo = frame("GRBG", 61, 47, 6);
    let source =
        SensorCameraMetadata::new(&photo, &recipe(0.3, 0.0), options(DemosaicAlgorithm::Rcd))
            .expect("metadata");
    let mut noise = GpuSensorNoise::default();
    let measure = |noise: &mut GpuSensorNoise, result| {
        noise.develop_with(&source, |slot| {
            slot.get_or_init(|| None);
            result
        })
    };
    assert!(measure(&mut noise, Err(GpuPreviewError::Cancelled)).is_err());
    assert!(!noise.is_measured());
    measure(&mut noise, Ok(())).expect("development");
    assert!(measure(&mut noise, Err(GpuPreviewError::Cancelled)).is_err());
    assert!(noise.is_measured());
}

fn develop(
    gpu: &GpuSensorProcessor,
    frame: &RawFrame,
    recipe: &EditRecipe,
    noise: &mut GpuSensorNoise,
) -> Vec<f32> {
    let (developed, _) = gpu
        .develop(
            &CpuPipeline::default(),
            frame,
            recipe,
            options(DemosaicAlgorithm::Rcd),
            noise,
            &CancellationToken::new(),
        )
        .expect("GPU development");
    readback_planes(gpu, &developed.captured().planes)
}

#[test]
#[ignore = "requires a GPU adapter; a slider step with the noise kept from the step before"]
fn a_slider_step_with_the_kept_noise_gives_the_same_pixels() {
    let _guard = crate::preview::test_support::gpu_test_guard();
    let gpu = processor();
    let photo = frame("GRBG", 301, 187, 6);
    let (before, after) = (recipe(0.3, 0.0), recipe(0.7, 0.5));

    let mut kept = GpuSensorNoise::default();
    let first = develop(&gpu, &photo, &before, &mut kept);
    assert!(kept.is_measured());
    let moved = develop(&gpu, &photo, &after, &mut kept);
    assert_ne!(first, moved);
    let fresh = develop(&gpu, &photo, &after, &mut GpuSensorNoise::default());
    assert!(moved == fresh, "the kept noise changed the pixels");

    // The step uses what is kept: with "too small to profile" in its place, nothing is filtered.
    let mut none = GpuSensorNoise::default();
    let source = SensorCameraMetadata::new(&photo, &after, options(DemosaicAlgorithm::Rcd))
        .expect("metadata");
    none.slot(&source).set(None).expect("empty slot");
    let untouched = develop(&gpu, &photo, &recipe(0.0, 0.0), &mut kept);
    assert!(develop(&gpu, &photo, &after, &mut none) == untouched);
}
