//! Neural denoise strength (`noise_reduction.neural`, #253) through the CPU
//! pipeline: an interactive camera source changes it without running the
//! network again, and every path develops the same image for it.

use std::error::Error;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use rohditor_core::{CancellationToken, CpuPipeline, PreviewOptions, RenderOptions};
use rohditor_demosaic::DemosaicAlgorithm;
use rohditor_edit::{EditRecipe, HighlightMethod};
use rohditor_image::{CameraColorMatrix, CameraMatrixOrigin, Orientation};
use rohditor_neural::{ModelId, NeuralDemosaicer, NeuralError, TileRunner, TileTensor};
use rohditor_raw::{
    CaptureMetadata, CfaPattern, ImageRect, LevelPattern, PhotometricInterpretation, RawFileInfo,
    RawFrame,
};

const WIDTH: usize = 64;
const HEIGHT: usize = 48;
const WHITE: f32 = 1000.0;
/// What the stand-in network outputs everywhere.
const DENOISED: f32 = 0.25;

/// A "network" that removes everything but a flat grey, and counts its tiles.
struct Flat(Arc<AtomicUsize>);

impl TileRunner for Flat {
    fn run_tile(&self, input: &TileTensor) -> Result<TileTensor, NeuralError> {
        self.0.fetch_add(1, Ordering::Relaxed);
        let (h, w) = (2 * input.height(), 2 * input.width());
        TileTensor::new(3, h, w, vec![DENOISED; 3 * h * w])
    }
}

fn pipeline() -> (CpuPipeline, Arc<AtomicUsize>) {
    let tiles = Arc::new(AtomicUsize::new(0));
    let id = ModelId {
        contract_version: 1,
        sha256: [7; 32],
    };
    let model = NeuralDemosaicer::new(Box::new(Flat(Arc::clone(&tiles))), id);
    (CpuPipeline::default().with_neural(Arc::new(model)), tiles)
}

fn options(demosaic: DemosaicAlgorithm) -> PreviewOptions {
    PreviewOptions {
        render: RenderOptions {
            demosaic,
            ..RenderOptions::default()
        },
        max_long_edge: WIDTH.max(HEIGHT),
    }
}

fn recipe(strength: f32) -> EditRecipe {
    let mut recipe = EditRecipe::default();
    recipe.raw.highlights.method = HighlightMethod::Off;
    recipe.noise_reduction.neural = strength;
    recipe
}

/// Raw value at `(x, y)`: a ramp plus a fixed pattern, all well below white.
fn raw(x: usize, y: usize) -> u16 {
    (300 + 3 * x + 2 * y + (x * 7 + y * 13) % 23) as u16
}

#[test]
fn a_new_strength_reuses_the_neural_pass_and_restores_the_photosites_at_zero()
-> Result<(), Box<dyn Error>> {
    let (pipeline, tiles) = pipeline();
    let frame = frame();
    let options = options(DemosaicAlgorithm::Neural);
    let full =
        pipeline.prepare_camera_source(&frame, &recipe(1.0), options, &CancellationToken::new())?;
    let passes = tiles.load(Ordering::Relaxed);
    assert!(full.image().data().iter().all(|&v| v == DENOISED));

    let none = full.clone().with_recipe(&recipe(0.0), options)?;
    assert_eq!(
        tiles.load(Ordering::Relaxed),
        passes,
        "no second network pass"
    );
    for (x, y) in [(5, 7), (6, 7), (5, 8), (40, 30)] {
        let channel = [[0, 1], [1, 2]][y % 2][x % 2];
        let value = none.image().pixel(x, y).expect("pixel")[channel];
        let expected = f32::from(raw(x, y)) / WHITE;
        assert!(
            (value - expected).abs() < 1e-5,
            "({x}, {y}): {value} vs {expected}"
        );
    }

    let again = none.with_recipe(&recipe(1.0), options)?;
    assert!(again.image().data().iter().all(|&v| v == DENOISED));
    Ok(())
}

#[test]
fn a_new_strength_measures_the_noise_of_its_own_image() -> Result<(), Box<dyn Error>> {
    let (pipeline, _) = pipeline();
    let (frame, options) = (frame(), options(DemosaicAlgorithm::Neural));
    let cancel = CancellationToken::new();
    let denoised = pipeline.prepare_camera_source(&frame, &recipe(1.0), options, &cancel)?;
    let of_denoised = denoised.noise_profiles(&cancel)?;
    let noisy = denoised.with_recipe(&recipe(0.0), options)?;
    let fresh = pipeline.prepare_camera_source(&frame, &recipe(0.0), options, &cancel)?;
    assert_eq!(
        noisy.noise_profiles(&cancel)?,
        fresh.noise_profiles(&cancel)?
    );
    assert_ne!(noisy.noise_profiles(&cancel)?, of_denoised);
    Ok(())
}

#[test]
fn the_export_develops_the_strength_as_the_interactive_source_does() -> Result<(), Box<dyn Error>> {
    let (pipeline, _) = pipeline();
    let frame = frame();
    let options = options(DemosaicAlgorithm::Neural);
    let cancel = CancellationToken::new();
    let interactive = pipeline
        .prepare_camera_source(&frame, &recipe(1.0), options, &cancel)?
        .with_recipe(&recipe(0.3), options)?;
    let interactive =
        pipeline.complete_camera_source(interactive.capture_cpu(&cancel)?, &cancel)?;
    let export = pipeline.prepare_export_source(&frame, &recipe(0.3), options.render, &cancel)?;
    assert_eq!(interactive.image().data(), export.image().data());
    assert!(export.image().data().iter().any(|&v| v != DENOISED));
    Ok(())
}

#[test]
fn the_direct_render_follows_the_strength_and_classic_demosaics_ignore_it()
-> Result<(), Box<dyn Error>> {
    let (pipeline, _) = pipeline();
    let frame = frame();
    let render = |demosaic, strength| {
        pipeline
            .render(&frame, &recipe(strength), options(demosaic).render)
            .map(|result| result.image.data().to_vec())
    };
    assert_ne!(
        render(DemosaicAlgorithm::Neural, 0.0)?,
        render(DemosaicAlgorithm::Neural, 1.0)?
    );
    assert_eq!(
        render(DemosaicAlgorithm::Amaze, 0.0)?,
        render(DemosaicAlgorithm::Amaze, 1.0)?
    );
    Ok(())
}

fn frame() -> RawFrame {
    let samples: Vec<u16> = (0..WIDTH * HEIGHT)
        .map(|i| raw(i % WIDTH, i / WIDTH))
        .collect();
    RawFrame {
        info: RawFileInfo {
            format: "synthetic".to_owned(),
            make: "Rohditor".to_owned(),
            model: "Neural strength fixture".to_owned(),
            clean_make: "Rohditor".to_owned(),
            clean_model: "Neural strength fixture".to_owned(),
            source_size_bytes: 0,
            source_identity: None,
            width: WIDTH,
            height: HEIGHT,
            components_per_pixel: 1,
            source_bits_per_sample: Some(16),
            decoded_bits_per_sample: 16,
            compression: None,
            active_area: Some(ImageRect {
                x: 0,
                y: 0,
                width: WIDTH,
                height: HEIGHT,
            }),
            crop_area: None,
            photometric_interpretation: PhotometricInterpretation::Cfa {
                pattern: CfaPattern {
                    name: "RGGB".to_owned(),
                    width: 2,
                    height: 2,
                },
            },
            black_levels: LevelPattern {
                values: vec![0.0; 4],
                repeat_width: 2,
                repeat_height: 2,
                components_per_pixel: 1,
            },
            white_levels: vec![WHITE; 4],
            as_shot_white_balance: [Some(1.0), Some(1.0), Some(1.0), None],
            xyz_to_camera: [[0.0; 3]; 4],
            color_matrices: vec![CameraColorMatrix {
                illuminant: "D65".to_owned(),
                values: vec![1.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 1.0],
                origin: CameraMatrixOrigin::DecoderDatabase,
            }],
            orientation: Orientation::Normal,
            capture: CaptureMetadata::default(),
            embedded_preview: None,
            embedded_lens_correction: None,
            baseline_exposure: None,
        },
        row_stride: WIDTH,
        mosaic: Arc::from(samples),
    }
}

/// Retained results remember the strength they were developed at, so a cache
/// that only compares recipes (the resident GPU preview) rebuilds for a new
/// one. Classic demosaics have no strength and serve every recipe.
#[test]
fn developed_pixels_only_match_their_own_strength() -> Result<(), Box<dyn Error>> {
    let (pipeline, _) = pipeline();
    let frame = frame();
    let cancel = CancellationToken::new();
    for (demosaic, serves_another) in [
        (DemosaicAlgorithm::Neural, false),
        (DemosaicAlgorithm::Amaze, true),
    ] {
        let options = options(demosaic);
        let source = pipeline.prepare_camera_source(&frame, &recipe(0.3), options, &cancel)?;
        let description = pipeline.describe_spatial_completion(&source, &cancel)?;
        let reconstructed = pipeline.prepare_preview_reconstruction(
            &frame,
            &recipe(0.3),
            options,
            &CancellationToken::new(),
        )?;
        assert!(description.matches_capture_recipe(&recipe(0.3)));
        assert!(reconstructed.matches_capture_recipe(&recipe(0.3)));
        assert_eq!(
            description.matches_capture_recipe(&recipe(1.0)),
            serves_another,
            "{demosaic:?}"
        );
        assert_eq!(
            reconstructed.matches_capture_recipe(&recipe(1.0)),
            serves_another,
            "{demosaic:?}"
        );
    }
    Ok(())
}
