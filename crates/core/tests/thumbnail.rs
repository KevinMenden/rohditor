//! Thumbnails of edited photos: their size follows the crop, and they look like the preview.

use std::sync::Arc;

use rohditor_core::{CancellationToken, CpuPipeline, OpticsService, PipelineError, PreviewOptions};
use rohditor_demosaic::DemosaicAlgorithm;
use rohditor_edit::{
    EditRecipe, LensProfileSelection, LinearGradient, LocalSettings, MaskComponent, MaskLayer,
    MaskMode, MaskPoint, MaskShape, NormalizedCropRect, RetouchMode, RetouchSpot,
};
use rohditor_image::{CameraColorMatrix, CameraMatrixOrigin, DisplayRgbImage, Orientation};
use rohditor_raw::{
    CaptureMetadata, CfaPattern, ChromaticCurves, EmbeddedCorrectionSource, EmbeddedLensCorrection,
    LevelPattern, PhotometricInterpretation, RadialCurve, RadialFrame, RationalValue, RawFileInfo,
    RawFrame,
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
            baseline_exposure: None,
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

const LENS_WIDTH: usize = 1500;
const LENS_HEIGHT: usize = 1000;

/// An asymmetric scene with content up to the edges: slanted soft stripes on a ramp, and a
/// bright disc left of the middle.
fn lens_scene() -> RawFrame {
    let value = |x: usize, y: usize| {
        let (x, y) = (x as f32 / LENS_WIDTH as f32, y as f32 / LENS_WIDTH as f32);
        let stripes = (40.0 * x + 25.0 * y).sin() * 120.0;
        let disc = 250.0 / (1.0 + (((x - 0.3).hypot(y - 0.25) - 0.08) * 150.0).exp());
        (250.0 + 200.0 * x + 100.0 * y + stripes + disc) as u16
    };
    let mosaic: Vec<u16> = (0..LENS_WIDTH * LENS_HEIGHT)
        .map(|index| value(index % LENS_WIDTH, index / LENS_WIDTH))
        .collect();
    let mut frame = ramp();
    frame.info.width = LENS_WIDTH;
    frame.info.height = LENS_HEIGHT;
    frame.row_stride = LENS_WIDTH;
    frame.mosaic = Arc::from(mosaic);
    frame
}

/// Distortion, color fringes and vignetting around an off-centre axis.
fn embedded_correction(distortion: f32) -> EmbeddedLensCorrection {
    let curve = |strength: f32| RadialCurve {
        knots: (0..=16)
            .map(|index| index as f32 / 16.0)
            .map(|radius| [radius, 1.0 + strength * radius * radius])
            .collect(),
    };
    EmbeddedLensCorrection {
        source: EmbeddedCorrectionSource::Dng,
        frame: RadialFrame::ActiveArea {
            center_x: 0.47,
            center_y: 0.54,
        },
        distortion: Some(curve(distortion)),
        chromatic_aberration: Some(ChromaticCurves {
            red: curve(0.002),
            blue: curve(-0.002),
        }),
        vignetting: Some(curve(1.2)),
    }
}

/// A crop, a mask and a clone spot, which all sit on the content of the corrected frame.
fn lens_recipe() -> EditRecipe {
    let mut recipe = EditRecipe::default();
    recipe.optics.profile = LensProfileSelection::Automatic;
    recipe.optics.distortion = true;
    recipe.optics.vignetting = true;
    recipe.optics.chromatic_aberration = true;
    recipe.geometry.crop = Some(NormalizedCropRect {
        left: 0.0,
        top: 0.05,
        right: 0.9,
        bottom: 1.0,
    });
    recipe.retouch.spots.push(RetouchSpot {
        mode: RetouchMode::Clone,
        points: vec![MaskPoint { x: 0.75, y: 0.3 }],
        radius: 0.05,
        feather: 0.3,
        opacity: 1.0,
        source_offset: MaskPoint { x: -0.45, y: 0.07 },
    });
    recipe.local.layers.push(MaskLayer {
        refine: Default::default(),
        id: 1,
        name: "Corner".to_owned(),
        enabled: true,
        opacity: 1.0,
        components: vec![MaskComponent {
            mode: MaskMode::Add,
            invert: false,
            shape: MaskShape::Linear(LinearGradient {
                start: MaskPoint { x: 0.6, y: 0.6 },
                end: MaskPoint { x: 0.75, y: 0.75 },
            }),
        }],
        settings: LocalSettings {
            exposure_ev: -1.0,
            ..LocalSettings::default()
        },
    });
    recipe
}

/// The largest and the mean difference between a thumbnail and the same render with optics at
/// the sensor's size, in 8-bit steps.
fn difference_to_full_size_optics(
    pipeline: &CpuPipeline,
    frame: &RawFrame,
    recipe: &EditRecipe,
    long_edge: usize,
) -> (u8, f64) {
    let thumbnail = pipeline
        .render_thumbnail(frame, recipe, long_edge, &CancellationToken::new())
        .expect("render thumbnail");
    let output = thumbnail.width().max(thumbnail.height());
    // The preview is sized by the whole frame, so look for the one whose crop has our size.
    let preview = (output..2 * output)
        .find_map(|max_long_edge| {
            let mut options = PreviewOptions {
                max_long_edge,
                ..PreviewOptions::default()
            };
            options.render.demosaic = DemosaicAlgorithm::Bilinear;
            let preview = pipeline
                .render_preview(frame, recipe, options)
                .expect("render preview")
                .image;
            ((preview.width(), preview.height()) == (thumbnail.width(), thumbnail.height()))
                .then_some(preview)
        })
        .expect("a preview of the thumbnail's size");
    let differences: Vec<u8> = (thumbnail.data().iter())
        .zip(preview.data())
        .map(|(left, right)| left.abs_diff(*right))
        .collect();
    let sum: f64 = differences.iter().map(|&value| f64::from(value)).sum();
    (
        differences.iter().copied().max().unwrap_or(0),
        sum / differences.len() as f64,
    )
}

#[test]
fn embedded_lens_corrections_look_as_if_made_at_full_size() {
    // The weak one just fits the full frame without a zoom. A plan made for the small frame
    // would zoom in, and so show less of the photo.
    for distortion in [-0.12, -0.015] {
        let mut frame = lens_scene();
        frame.info.embedded_lens_correction = Some(embedded_correction(distortion));
        let difference =
            difference_to_full_size_optics(&CpuPipeline::default(), &frame, &lens_recipe(), 300);
        assert!(
            difference.0 <= 2 && difference.1 <= 0.1,
            "{distortion}: {difference:?}"
        );
    }
}

#[test]
fn lensfun_corrections_look_as_if_made_at_full_size() {
    let mut frame = lens_scene();
    let info = &mut frame.info;
    info.make = "Sony".to_owned();
    info.model = "ILCE-6400".to_owned();
    info.clean_make = "Sony".to_owned();
    info.clean_model = "Alpha 6400".to_owned();
    info.capture.lens_make = Some("Tamron".to_owned());
    info.capture.lens_model = Some("Tamron 17-70mm F/2.8 Di III-A VC RXD".to_owned());
    let whole = |numerator| {
        Some(RationalValue {
            numerator,
            denominator: 1,
        })
    };
    // The wide end, where this lens distorts the most.
    info.capture.focal_length = whole(17);
    info.capture.aperture = whole(4);
    info.capture.focus_distance = whole(10);
    let optics = OpticsService::load_bundled().expect("bundled Lensfun data");
    let pipeline = CpuPipeline::new(Arc::new(optics));
    let difference = difference_to_full_size_optics(&pipeline, &frame, &lens_recipe(), 300);
    assert!(difference.0 <= 2 && difference.1 <= 0.1, "{difference:?}");
}
