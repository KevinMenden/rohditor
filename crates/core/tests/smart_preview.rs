//! Smart previews: camera-native pixels before white balance, small enough, and described well
//! enough to render them without the RAW.

use std::sync::Arc;

use rohditor_core::{
    CAMERA_PROFILE_EVALUATOR_VERSION, CancellationToken, CpuPipeline, PipelineError,
    PreviewOptions, upstream_hash,
};
use rohditor_demosaic::DemosaicAlgorithm;
use rohditor_edit::{EditRecipe, HighlightMethod, WhiteBalance};
use rohditor_image::{LinearRgbSpace, Orientation};
use rohditor_raw::{
    CameraColorMatrix, CameraMatrixOrigin, CaptureMetadata, CfaPattern, ImageRect, LevelPattern,
    PhotometricInterpretation, RawFileInfo, RawFrame,
};
use rohditor_smartpreview::{
    ColorMatrixOrigin, MAX_LONG_EDGE, SmartPreview, decode_smart_preview, encode_smart_preview,
};

/// Camera-native colors of the left and the right half of the test photo.
const LEFT: [f32; 3] = [0.1, 0.4, 0.2];
const RIGHT: [f32; 3] = [0.3, 0.2, 0.05];

/// An RGGB photo whose left third is [`LEFT`] and the rest [`RIGHT`].
fn photo(width: usize, height: usize) -> RawFrame {
    let sample = |x: usize, y: usize| {
        let color = if x < width / 3 { LEFT } else { RIGHT };
        (color[x % 2 + y % 2] * 1000.0) as u16
    };
    let mosaic: Vec<u16> = (0..width * height)
        .map(|index| sample(index % width, index / width))
        .collect();
    RawFrame {
        info: RawFileInfo {
            format: "synthetic".to_owned(),
            make: "ROHDITOR".to_owned(),
            model: "RD-1".to_owned(),
            clean_make: "Rohditor".to_owned(),
            clean_model: "One".to_owned(),
            source_size_bytes: 0,
            source_identity: None,
            width,
            height,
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
            as_shot_white_balance: [Some(2.0), Some(1.0), Some(1.5), None],
            xyz_to_camera: [[0.0; 3]; 4],
            color_matrices: vec![CameraColorMatrix {
                illuminant: "D65".to_owned(),
                values: vec![1.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 1.0],
                origin: CameraMatrixOrigin::EmbeddedDng,
            }],
            orientation: Orientation::Rotate90,
            capture: CaptureMetadata::default(),
            embedded_preview: None,
            embedded_lens_correction: None,
        },
        row_stride: width,
        mosaic: Arc::from(mosaic),
    }
}

fn develop(frame: &RawFrame, recipe: &EditRecipe) -> SmartPreview {
    CpuPipeline::default()
        .develop_smart_preview(
            frame,
            recipe,
            DemosaicAlgorithm::Bilinear,
            &CancellationToken::new(),
        )
        .expect("develop smart preview")
}

#[test]
fn a_large_photo_is_reduced_and_a_small_one_never_enlarged() {
    for (source, expected) in [
        ((3 * MAX_LONG_EDGE / 2, 60), (MAX_LONG_EDGE, 40)),
        ((60, 3 * MAX_LONG_EDGE / 2), (40, MAX_LONG_EDGE)),
        ((120, 80), (120, 80)),
    ] {
        let preview = develop(&photo(source.0, source.1), &EditRecipe::default());
        let image = preview.image();
        assert_eq!((image.width(), image.height()), expected);
        let metadata = preview.metadata();
        assert_eq!((metadata.source_width, metadata.source_height), source);
    }
}

#[test]
fn the_source_size_is_that_of_the_cropped_sensor() {
    let mut frame = photo(120, 80);
    frame.info.crop_area = Some(ImageRect {
        x: 4,
        y: 2,
        width: 100,
        height: 60,
    });
    let preview = develop(&frame, &EditRecipe::default());
    let metadata = preview.metadata();
    assert_eq!((metadata.source_width, metadata.source_height), (100, 60));
    assert_eq!(
        (preview.image().width(), preview.image().height()),
        (100, 60)
    );
}

#[test]
fn pixels_are_camera_native_as_the_sensor_saw_them() {
    let mut recipe = EditRecipe::default();
    // Edits of later stages are not in the pixels.
    recipe.light.exposure_ev = 2.0;
    let preview = develop(&photo(3 * MAX_LONG_EDGE / 2, 60), &recipe);
    let image = preview.image();
    assert_eq!(image.space(), LinearRgbSpace::CameraNative);
    // Neither turned upright nor white balanced.
    for (x, expected) in [(400, LEFT), (2000, RIGHT)] {
        let pixel = image.pixel(x, 20).expect("pixel");
        for (channel, value) in pixel.iter().enumerate() {
            assert!((value - expected[channel]).abs() < 1e-5, "{x}: {pixel:?}");
        }
    }
    assert_eq!(preview.metadata().source_orientation, Orientation::Rotate90);
}

#[test]
fn the_metadata_describes_the_camera_and_the_development() {
    let recipe = EditRecipe::default();
    let preview = develop(&photo(120, 80), &recipe);
    let metadata = preview.metadata();
    let camera = &metadata.camera;
    assert_eq!(
        [
            &camera.make,
            &camera.model,
            &camera.clean_make,
            &camera.clean_model
        ],
        ["ROHDITOR", "RD-1", "Rohditor", "One"]
    );
    assert_eq!(
        camera.as_shot_white_balance,
        [Some(2.0), Some(1.0), Some(1.5), None]
    );
    assert_eq!(
        camera.color_matrices[0].origin,
        ColorMatrixOrigin::EmbeddedDng
    );
    assert_eq!(
        metadata.camera_profile_key,
        format!("automatic/v{CAMERA_PROFILE_EVALUATOR_VERSION}")
    );
    assert_eq!(metadata.demosaic, "bilinear");
    assert_eq!(metadata.upstream_hash, upstream_hash(&recipe, "bilinear"));

    let bytes = encode_smart_preview(&preview).expect("encode");
    let stored = decode_smart_preview(&bytes).expect("decode");
    assert_eq!(stored.metadata(), metadata);
}

#[test]
fn it_is_the_reconstruction_of_the_desktop_preview() {
    let mut recipe = EditRecipe::default();
    recipe.raw.highlights.method = HighlightMethod::Opposed;
    recipe.capture_sharpening.enabled = true;
    recipe.color.white_balance = WhiteBalance::TemperatureTint {
        temperature: 4000.0,
        tint: 0.0,
    };
    let frame = photo(300, 200);
    let mut options = PreviewOptions::default();
    options.render.demosaic = DemosaicAlgorithm::Bilinear;
    let reconstruction = CpuPipeline::default()
        .prepare_preview_reconstruction(&frame, &recipe, options, &CancellationToken::new())
        .expect("reconstruct");
    assert_eq!(develop(&frame, &recipe).image(), reconstruction.image());
}

#[test]
fn a_cancelled_development_stops() {
    let cancelled = CancellationToken::new();
    cancelled.cancel();
    let result = CpuPipeline::default().develop_smart_preview(
        &photo(120, 80),
        &EditRecipe::default(),
        DemosaicAlgorithm::Bilinear,
        &cancelled,
    );
    assert!(matches!(result, Err(PipelineError::Cancelled)));
}
