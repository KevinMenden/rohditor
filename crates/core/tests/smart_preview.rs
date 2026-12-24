//! Smart previews: camera-native pixels before white balance, small enough, and described well
//! enough to render them without the RAW.

use std::sync::Arc;

use rohditor_core::{
    CAMERA_PROFILE_EVALUATOR_VERSION, CancellationToken, CpuPipeline, LutSet, OutputPolicy,
    PipelineError, PreviewOptions, render_from_smart_preview, upstream_hash,
};
use rohditor_demosaic::DemosaicAlgorithm;
use rohditor_edit::{
    EditRecipe, HighlightMethod, LinearGradient, LocalSettings, LutLook, MaskComponent, MaskLayer,
    MaskMode, MaskPoint, MaskShape, NormalizedCropRect, RetouchMode, RetouchSpot, WhiteBalance,
};
use rohditor_image::{
    CameraColorMatrix, CameraMatrixOrigin, DisplayRgbImage, LinearRgbSpace, Orientation,
};
use rohditor_lut::CubeLut;
use rohditor_raw::{
    CaptureMetadata, CfaPattern, ImageRect, LevelPattern, PhotometricInterpretation, RawFileInfo,
    RawFrame,
};
use rohditor_smartpreview::{
    MAX_LONG_EDGE, SmartPreview, decode_smart_preview, encode_smart_preview,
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
            baseline_exposure: None,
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
        CameraMatrixOrigin::EmbeddedDng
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

/// A photo with a gentle color gradient. It stays below every channel's clipping level, which
/// depends on the white balance: above it a smart preview cannot match (see `upstream_hash`).
fn gradient(width: usize, height: usize) -> RawFrame {
    let sample = |x: usize, y: usize| {
        let (u, v) = (x as f32 / width as f32, y as f32 / height as f32);
        let color = [0.04 + 0.1 * u, 0.1 + 0.15 * v, 0.15 - 0.09 * u * v];
        (color[x % 2 + y % 2] * 1000.0) as u16
    };
    let mut frame = photo(width, height);
    frame.mosaic = (0..width * height)
        .map(|index| sample(index % width, index / width))
        .collect();
    frame
}

/// An edit of every kind the phone can show: tone, white balance, crop, a retouch spot and a
/// mask layer.
fn edits() -> [(&'static str, EditRecipe); 4] {
    let mut exposure = EditRecipe::default();
    exposure.light.exposure_ev = 0.8;
    let mut white_balance = EditRecipe::default();
    white_balance.color.white_balance = WhiteBalance::TemperatureTint {
        temperature: 5200.0,
        tint: 0.1,
    };
    let mut combined = white_balance.clone();
    combined.light.contrast = 0.4;
    combined.presence.clarity = 0.5;
    combined.effects.vignette.amount = -0.5;
    combined.geometry.crop = Some(NormalizedCropRect {
        left: 0.1,
        top: 0.2,
        right: 0.7,
        bottom: 0.9,
    });
    combined.retouch.spots.push(RetouchSpot {
        mode: RetouchMode::Clone,
        points: vec![MaskPoint { x: 0.3, y: 0.4 }],
        radius: 0.05,
        feather: 0.3,
        opacity: 1.0,
        source_offset: MaskPoint { x: 0.3, y: 0.1 },
    });
    combined.local.layers.push(MaskLayer {
        refine: Default::default(),
        id: 1,
        name: "Corner".to_owned(),
        enabled: true,
        opacity: 1.0,
        components: vec![MaskComponent {
            mode: MaskMode::Add,
            invert: false,
            shape: MaskShape::Linear(LinearGradient {
                start: MaskPoint { x: 0.2, y: 0.3 },
                end: MaskPoint { x: 0.7, y: 0.6 },
            }),
        }],
        settings: LocalSettings {
            exposure_ev: -1.0,
            ..LocalSettings::default()
        },
    });
    combined.lut = Some(LutLook {
        name: "Swapped".to_owned(),
        content_hash: LUT_HASH.to_owned(),
        amount: 0.7,
    });
    [
        ("no edit", EditRecipe::default()),
        ("exposure", exposure),
        ("white balance", white_balance),
        ("combined", combined),
    ]
}

const LUT_HASH: &str = "abababababababababababababababababababababababababababababababab";

/// The LUT of the combined edit, which swaps red and blue.
fn luts() -> LutSet {
    let mut cube = "LUT_3D_SIZE 2\n".to_owned();
    for index in 0..8 {
        cube += &format!("{} {} {}\n", index / 4, index / 2 % 2, index % 2);
    }
    let lut = CubeLut::parse(cube.as_bytes()).expect("cube");
    LutSet::default().with_lut(LUT_HASH.to_owned(), Arc::new(lut))
}

fn render(preview: &SmartPreview, recipe: &EditRecipe, long_edge: usize) -> DisplayRgbImage<u8> {
    render_from_smart_preview(
        preview,
        recipe,
        long_edge,
        OutputPolicy::default(),
        &luts(),
        &CancellationToken::new(),
    )
    .expect("render smart preview")
}

/// In memory both run the same stages on the same numbers, so the renders are identical. A file
/// holds the pixels with loss, which changes few values by more than one of 255 levels. The largest
/// changes are in the dark channel of a saturated color: it is a small difference of large values,
/// where the sRGB curve is steepest. So this compares the average.
#[test]
fn a_render_from_the_smart_preview_matches_the_one_from_the_raw() {
    let frame = gradient(300, 200);
    let developed = develop(&frame, &EditRecipe::default());
    let bytes = encode_smart_preview(&developed).expect("encode");
    let stored = decode_smart_preview(&bytes).expect("decode");
    let mut options = PreviewOptions::default();
    options.render.demosaic = DemosaicAlgorithm::Bilinear;
    for (name, recipe) in edits() {
        let expected = CpuPipeline::default()
            .with_luts(luts())
            .render_preview(&frame, &recipe, options)
            .expect("render from RAW")
            .image;
        assert_eq!(render(&developed, &recipe, 300), expected, "{name}");
        let from_file = render(&stored, &recipe, 300);
        let total: u32 = (from_file.data().iter())
            .zip(expected.data())
            .map(|(left, right)| u32::from(left.abs_diff(*right)))
            .sum();
        let average = f64::from(total) / expected.data().len() as f64;
        assert!(average < 0.25, "{name}: {average}");
    }
}

/// So that the LUT of the combined edit above is not one that changes nothing.
#[test]
fn a_lut_changes_the_render_and_one_that_is_not_there_is_left_out() {
    let preview = develop(&gradient(60, 40), &EditRecipe::default());
    let [.., (_, with_lut)] = edits();
    let mut without_lut = with_lut.clone();
    without_lut.lut = None;
    let plain = render(&preview, &without_lut, 60);
    assert_ne!(render(&preview, &with_lut, 60), plain);
    let missing = render_from_smart_preview(
        &preview,
        &with_lut,
        60,
        OutputPolicy::default(),
        &LutSet::default(),
        &CancellationToken::new(),
    );
    assert_eq!(missing.expect("render"), plain);
}

/// The baseline exposure of a DNG brightens the photo as the Exposure slider would, from the RAW and
/// from its smart preview file.
#[test]
fn the_baseline_exposure_is_applied_from_the_raw_and_from_the_smart_preview() {
    let mut frame = gradient(300, 200);
    let mut options = PreviewOptions::default();
    options.render.demosaic = DemosaicAlgorithm::Bilinear;
    let mut exposure = EditRecipe::default();
    exposure.light.exposure_ev = 1.5;
    let from_raw = |frame: &RawFrame, recipe: &EditRecipe| {
        CpuPipeline::default()
            .render_preview(frame, recipe, options)
            .expect("render from RAW")
            .image
    };
    let largest_difference = |left: &DisplayRgbImage<u8>, right: &DisplayRgbImage<u8>| {
        (left.data().iter().zip(right.data()))
            .map(|(left, right)| left.abs_diff(*right))
            .max()
    };
    let expected = from_raw(&frame, &exposure);

    frame.info.baseline_exposure = Some(1.5);
    let recipe = EditRecipe::default();
    let raw = from_raw(&frame, &recipe);
    assert!(largest_difference(&raw, &expected) <= Some(1));

    let developed = develop(&frame, &recipe);
    assert_eq!(render(&developed, &recipe, 300), raw);
    let bytes = encode_smart_preview(&developed).expect("encode");
    let stored = decode_smart_preview(&bytes).expect("decode");
    assert_eq!(stored.metadata().camera.baseline_exposure, Some(1.5));
}

#[test]
fn a_smaller_render_has_the_requested_size() {
    let developed = develop(&gradient(300, 200), &EditRecipe::default());
    let size = |recipe: &EditRecipe, long_edge| {
        let image = render(&developed, recipe, long_edge);
        (image.width(), image.height())
    };
    let mut recipe = EditRecipe::default();
    // The photo is turned upright.
    assert_eq!(size(&recipe, 150), (100, 150));
    assert_eq!(size(&recipe, 1000), (200, 300), "never enlarged");
    recipe.geometry.crop = Some(NormalizedCropRect {
        left: 0.0,
        top: 0.0,
        right: 0.5,
        bottom: 0.5,
    });
    assert_eq!(size(&recipe, 75), (50, 75));
}

#[test]
fn a_mask_layer_that_only_sharpens_changes_nothing() {
    let [_, _, _, (_, mut recipe)] = edits();
    let developed = develop(&gradient(300, 200), &EditRecipe::default());
    let expected = render(&developed, &recipe, 300);
    recipe.local.layers[0].settings.detail.sharpening = 0.5;
    assert_eq!(render(&developed, &recipe, 300), expected);
}
