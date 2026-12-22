//! Thumbnails of edited photos: their size follows the crop, and they look like the preview.

use std::sync::Arc;

use rohditor_core::{CancellationToken, CpuPipeline, PipelineError, PreviewOptions};
use rohditor_edit::{EditRecipe, NormalizedCropRect};
use rohditor_image::{DisplayRgbImage, Orientation};
use rohditor_raw::{
    CameraColorMatrix, CameraMatrixOrigin, CaptureMetadata, CfaPattern, LevelPattern,
    PhotometricInterpretation, RawFileInfo, RawFrame,
};

const WIDTH: usize = 480;
const HEIGHT: usize = 320;

/// Gets brighter from left to right and, half as much, from top to bottom.
fn ramp() -> RawFrame {
    let value = |x: usize, y: usize| 100 + 500 * x / WIDTH + 250 * y / HEIGHT;
    let mosaic: Vec<u16> = (0..WIDTH * HEIGHT)
        .map(|index| value(index % WIDTH, index / WIDTH) as u16)
        .collect();
    RawFrame {
        info: RawFileInfo {
            format: "synthetic".to_owned(),
            make: "Rohditor".to_owned(),
            model: "Ramp fixture".to_owned(),
            clean_make: "Rohditor".to_owned(),
            clean_model: "Ramp fixture".to_owned(),
            source_size_bytes: 0,
            source_identity: None,
            width: WIDTH,
            height: HEIGHT,
            components_per_pixel: 1,
            source_bits_per_sample: Some(16),
            decoded_bits_per_sample: 16,
            compression: None,
            active_area: None,
            crop_area: None,
            photometric_interpretation: PhotometricInterpretation::Cfa {
                pattern: CfaPattern {
                    name: "RGGB".to_owned(),
                    width: 2,
                    height: 2,
                },
            },
            black_levels: LevelPattern {
                values: vec![0.0],
                repeat_width: 1,
                repeat_height: 1,
                components_per_pixel: 1,
            },
            white_levels: vec![1000.0],
            as_shot_white_balance: [Some(1.0), Some(1.0), Some(1.0), None],
            xyz_to_camera: [[0.0; 3]; 4],
            color_matrices: vec![CameraColorMatrix {
                illuminant: "D65".to_owned(),
                values: vec![1.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 1.0],
                origin: CameraMatrixOrigin::DecoderDatabase,
            }],
            orientation: Orientation::Rotate90,
            capture: CaptureMetadata::default(),
            embedded_preview: None,
            embedded_lens_correction: None,
        },
        row_stride: WIDTH,
        mosaic: Arc::from(mosaic),
    }
}

fn thumbnail(recipe: &EditRecipe, long_edge: usize) -> DisplayRgbImage<u8> {
    CpuPipeline::default()
        .render_thumbnail(&ramp(), recipe, long_edge, &CancellationToken::new())
        .expect("render thumbnail")
}

#[test]
fn the_long_edge_is_that_of_the_cropped_photo() {
    let size = |recipe: &EditRecipe, long_edge| {
        let image = thumbnail(recipe, long_edge);
        (image.width(), image.height())
    };
    let mut recipe = EditRecipe::default();
    assert_eq!(size(&recipe, 120), (80, 120));
    // A quarter of the upright 320x480 photo's height.
    recipe.geometry.crop = Some(NormalizedCropRect {
        left: 0.0,
        top: 0.5,
        right: 0.5,
        bottom: 0.75,
    });
    assert_eq!(size(&recipe, 80), (80, 60));
    assert_eq!(size(&recipe, 1000), (160, 120), "never enlarged");
}

#[test]
fn a_thumbnail_looks_like_the_preview_without_its_detail_settings() {
    let mut recipe = EditRecipe::default();
    recipe.light.exposure_ev = -0.5;
    recipe.light.contrast = 0.4;
    let options = PreviewOptions {
        max_long_edge: 120,
        ..PreviewOptions::default()
    };
    let preview = CpuPipeline::default()
        .render_preview(&ramp(), &recipe, options)
        .expect("render preview")
        .image;
    recipe.noise_reduction.luminance = 0.5;
    recipe.capture_sharpening.enabled = true;
    let thumbnail = thumbnail(&recipe, 120);
    let differs = (preview.data().iter())
        .zip(thumbnail.data())
        .map(|(left, right)| left.abs_diff(*right))
        .max();
    assert!(differs <= Some(2), "differs by {differs:?}");
}

#[test]
fn a_cancelled_thumbnail_stops() {
    let cancelled = CancellationToken::new();
    cancelled.cancel();
    let result =
        CpuPipeline::default().render_thumbnail(&ramp(), &EditRecipe::default(), 120, &cancelled);
    assert!(matches!(result, Err(PipelineError::Cancelled)));
}
