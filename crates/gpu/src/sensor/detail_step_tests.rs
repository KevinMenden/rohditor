//! A detail slider step from the kept demosaiced image against developing the RAW again.
use std::sync::Arc;

use rohditor_core::{
    CancellationToken, CpuPipeline, PreviewOptions, RawCropPolicy, RenderOptions, StageTimings,
};
use rohditor_demosaic::DemosaicAlgorithm;
use rohditor_edit::{DetailSettings, EditRecipe};
use rohditor_raw::RawFrame;

use super::demosaic_tests::{frame, readback_planes};
use super::tests::processor;
use super::{GpuDevelopedSource, GpuSensorNoise, GpuSensorProcessor};
use crate::{GpuPreviewError, SpatialMetrics};

struct Step<'a> {
    gpu: &'a GpuSensorProcessor,
    photo: &'a RawFrame,
    demosaic: DemosaicAlgorithm,
}

impl Step<'_> {
    fn options(&self) -> PreviewOptions {
        PreviewOptions {
            render: RenderOptions {
                raw_crop_policy: RawCropPolicy::Recommended,
                demosaic: self.demosaic,
                ..RenderOptions::default()
            },
            ..PreviewOptions::default()
        }
    }

    fn develop_raw(&self, recipe: &EditRecipe) -> GpuDevelopedSource {
        let (cpu, token) = (CpuPipeline::default(), CancellationToken::new());
        let mut noise = GpuSensorNoise::default();
        (self.gpu)
            .develop(&cpu, self.photo, recipe, self.options(), &mut noise, &token)
            .expect("development")
            .0
    }

    fn develop_image(
        &self,
        image: &GpuDevelopedSource,
        recipe: &EditRecipe,
        noise: &mut GpuSensorNoise,
    ) -> Result<(GpuDevelopedSource, SpatialMetrics), GpuPreviewError> {
        let (cpu, token) = (CpuPipeline::default(), CancellationToken::new());
        (self.gpu).develop_detail(
            &cpu,
            image,
            self.photo,
            recipe,
            self.options(),
            noise,
            StageTimings::default(),
            &token,
        )
    }

    fn pixels(&self, source: &GpuDevelopedSource) -> Vec<f32> {
        readback_planes(self.gpu, &source.captured().planes)
    }
}

fn recipe(change: impl FnOnce(&mut DetailSettings)) -> EditRecipe {
    let mut settings = DetailSettings::default();
    change(&mut settings);
    EditRecipe::default().with_detail_settings(settings)
}

#[test]
#[ignore = "requires a GPU adapter; detail settings on the kept demosaiced image"]
fn a_step_from_the_demosaiced_image_gives_the_pixels_of_a_new_development() {
    let _guard = crate::preview::test_support::gpu_test_guard();
    let gpu = processor();
    // Larger than a tile, and different in every direction.
    let photo = frame("GRBG", 603, 187, 6);
    for demosaic in [
        DemosaicAlgorithm::Bilinear,
        DemosaicAlgorithm::MalvarHeCutler,
        DemosaicAlgorithm::Rcd,
        DemosaicAlgorithm::Amaze,
    ] {
        let step = Step {
            gpu: &gpu,
            photo: &photo,
            demosaic,
        };
        let image = step.develop_raw(&recipe(|_| {}));
        assert!(image.is_demosaiced_image());
        let demosaiced = step.pixels(&image);
        // Kept over the steps, like the image.
        let mut noise = GpuSensorNoise::default();
        for (name, recipe) in [
            ("noise", recipe(|d| d.noise_reduction.luminance = 0.6)),
            ("color noise", recipe(|d| d.noise_reduction.chroma = 0.5)),
            ("moiré", recipe(|d| d.false_color.steps = 2)),
            (
                "sharpening",
                recipe(|d| {
                    d.capture_sharpening.enabled = true;
                    d.capture_sharpening.amount = 0.8;
                }),
            ),
        ] {
            let (moved, metrics) = step.develop_image(&image, &recipe, &mut noise).expect(name);
            let context = format!("{name} after {}", demosaic.stable_name());
            assert_eq!(metrics.uploaded_bytes, 0, "{context}");
            let moved = step.pixels(&moved);
            assert!(moved != demosaiced, "{context}: the stage must act");
            assert!(
                moved == step.pixels(&step.develop_raw(&recipe)),
                "{context}"
            );
            assert!(step.pixels(&image) == demosaiced, "{context}: input kept");
        }
    }
}

#[test]
#[ignore = "requires a GPU adapter; which image a detail step accepts, and its memory"]
fn a_step_needs_the_right_image_and_room_for_a_second_one() {
    let _guard = crate::preview::test_support::gpu_test_guard();
    let mut gpu = processor();
    let photo = frame("RGGB", 303, 187, 6);
    let demosaic = DemosaicAlgorithm::Rcd;
    let (plain, denoised) = (
        recipe(|_| {}),
        recipe(|d| d.noise_reduction.luminance = 0.6),
    );
    let mut noise = GpuSensorNoise::default();
    let step = Step {
        gpu: &gpu,
        photo: &photo,
        demosaic,
    };
    let image = step.develop_raw(&plain);
    let planes = image.captured().estimated_bytes();
    let options = step.options();
    assert!(gpu.fits_demosaiced_image(&photo, &denoised, options));
    assert!(
        !gpu.fits_demosaiced_image(&photo, &plain, options),
        "it is the image"
    );

    // Nothing to do: the same planes again.
    let (same, _) = step
        .develop_image(&image, &plain, &mut noise)
        .expect("shared");
    assert!(Arc::ptr_eq(
        &same.captured().planes,
        &image.captured().planes
    ));
    drop(same);

    let mismatch = |step: &Step<'_>, image: &GpuDevelopedSource| {
        let result = step.develop_image(image, &denoised, &mut GpuSensorNoise::default());
        matches!(result, Err(GpuPreviewError::BaseMismatch { .. }))
    };
    let other = Step {
        demosaic: DemosaicAlgorithm::Bilinear,
        ..step
    };
    assert!(mismatch(&other, &image), "another demosaic");
    let finished = step.develop_raw(&denoised);
    assert!(mismatch(&step, &finished), "after the detail stage");
    drop(finished);

    let reserved = crate::gpu_memory_reservations().current_bytes;
    gpu.set_budget(reserved + planes + planes / 2);
    let step = Step {
        gpu: &gpu,
        photo: &photo,
        demosaic,
    };
    assert!(!gpu.fits_demosaiced_image(&photo, &denoised, options));
    let result = step.develop_image(&image, &denoised, &mut noise);
    assert!(matches!(result, Err(GpuPreviewError::OverBudget { .. })));
    assert_eq!(crate::gpu_memory_reservations().current_bytes, reserved);
}
