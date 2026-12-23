//! Retouch spots through the whole CPU pipeline: the fit preview, its cached base, the
//! full-size render and the export all heal the same spot, and crop and orientation never move
//! it off its content.

use std::error::Error;
use std::sync::Arc;

use rohditor_core::{
    CancellationToken, CpuPipeline, CpuPreviewWorkspace, DitherMode, ExportColorSpace, ExportImage,
    OutputBitDepth, OutputSize, PipelineError, PreviewOptions, RenderOptions,
};
use rohditor_edit::{EditRecipe, MaskPoint, NormalizedCropRect, RetouchMode, RetouchSpot};
use rohditor_image::{CameraColorMatrix, CameraMatrixOrigin, DisplayRgbImage, Orientation};
use rohditor_raw::{
    CaptureMetadata, CfaPattern, ImageRect, LevelPattern, PhotometricInterpretation, RawFileInfo,
    RawFrame,
};

const WIDTH: usize = 128;
const HEIGHT: usize = 96;
/// The blemish: a bright disc of radius 4 px around (40, 52) on a flat grey frame.
const BLEMISH: (f32, f32) = (40.0, 52.0);

fn frame_with_blemish() -> RawFrame {
    let black = [64.0_f32, 80.0, 96.0, 112.0];
    let white = [1064.0_f32, 1080.0, 1096.0, 1112.0];
    let samples: Vec<u16> = (0..WIDTH * HEIGHT)
        .map(|index| {
            let (x, y) = (index % WIDTH, index / WIDTH);
            let phase = (y & 1) * 2 + (x & 1);
            let blemish = (x as f32 + 0.5 - BLEMISH.0).hypot(y as f32 + 0.5 - BLEMISH.1) < 4.0;
            let value = if blemish { 0.8 } else { 0.25 };
            (black[phase] + value * (white[phase] - black[phase])).round() as u16
        })
        .collect();
    RawFrame {
        info: RawFileInfo {
            format: "synthetic".to_owned(),
            make: "Rohditor".to_owned(),
            model: "Retouch fixture".to_owned(),
            clean_make: "Rohditor".to_owned(),
            clean_model: "Retouch fixture".to_owned(),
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
                values: black.to_vec(),
                repeat_width: 2,
                repeat_height: 2,
                components_per_pixel: 1,
            },
            white_levels: white.to_vec(),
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

/// Heals the blemish from 30 px to its right.
fn healed_recipe(mode: RetouchMode) -> EditRecipe {
    let mut recipe = EditRecipe::default();
    recipe.retouch.spots.push(RetouchSpot {
        mode,
        points: vec![MaskPoint {
            x: BLEMISH.0 / WIDTH as f32,
            y: BLEMISH.1 / HEIGHT as f32,
        }],
        radius: 8.0 / WIDTH as f32,
        feather: 0.3,
        opacity: 1.0,
        source_offset: MaskPoint {
            x: 30.0 / WIDTH as f32,
            y: 0.0,
        },
    });
    recipe
}

fn green(image: &DisplayRgbImage<u8>, x: usize, y: usize) -> i32 {
    i32::from(image.data()[y * image.row_stride() + x * 3 + 1])
}

/// The green value at the blemish's centre, and at a background pixel far from it, for an
/// image of `scale` times the frame's size.
fn blemish_and_background(image: &DisplayRgbImage<u8>, scale: f32) -> (i32, i32) {
    let at = |x: f32, y: f32| green(image, (x * scale) as usize, (y * scale) as usize);
    (at(BLEMISH.0, BLEMISH.1), at(100.0, 20.0))
}

#[test]
fn the_preview_its_cached_base_the_render_and_the_export_all_heal_the_spot()
-> Result<(), Box<dyn Error>> {
    let frame = frame_with_blemish();
    let pipeline = CpuPipeline::default();
    let untouched = pipeline.render(&frame, &EditRecipe::default(), RenderOptions::default())?;
    let (blemish, background) = blemish_and_background(&untouched.image, 1.0);
    assert!(blemish > background + 40, "{blemish} vs {background}");

    for mode in RetouchMode::ALL {
        let recipe = healed_recipe(mode);
        let full = pipeline.render(&frame, &recipe, RenderOptions::default())?;
        let (spot, background) = blemish_and_background(&full.image, 1.0);
        assert!(
            (spot - background).abs() <= 2,
            "{mode:?}: {spot} vs {background}"
        );

        let export = pipeline.render_export(
            &frame,
            &recipe,
            RenderOptions::default(),
            OutputBitDepth::Eight,
            DitherMode::None,
            OutputSize::Original,
            None,
            ExportColorSpace::Srgb,
        )?;
        let ExportImage::Rgb8(export) = &export.image else {
            panic!("8-bit export expected");
        };
        assert_eq!(export.data(), full.image.data(), "{mode:?}");

        let options = PreviewOptions {
            render: RenderOptions::default(),
            max_long_edge: 64,
        };
        let preview = pipeline.render_preview(&frame, &recipe, options)?;
        let (spot, background) = blemish_and_background(&preview.image, 0.5);
        assert!(
            (spot - background).abs() <= 2,
            "{mode:?}: {spot} vs {background}"
        );

        // The cached base carries the spot, so a slider on top reuses it ...
        let token = CancellationToken::new();
        let base = pipeline.prepare_preview_base(&frame, &recipe, options, &token)?;
        assert!(!base.timings().retouch.is_zero());
        let mut workspace = CpuPreviewWorkspace::default();
        let cached = pipeline.render_preview_from_base(
            &base,
            &recipe,
            options.render.output_policy,
            &mut workspace,
            &token,
        )?;
        assert_eq!(cached.image.data(), preview.image.data(), "{mode:?}");
        let mut brighter = recipe.clone();
        brighter.light.exposure_ev = 0.5;
        pipeline.render_preview_from_base(
            &base,
            &brighter,
            options.render.output_policy,
            &mut workspace,
            &token,
        )?;
        // ... and a base without it is never mistaken for one with it.
        let moved = {
            let mut moved = recipe.clone();
            moved.retouch.spots[0].source_offset.x = -0.2;
            moved
        };
        let error = pipeline
            .render_preview_from_base(
                &base,
                &moved,
                options.render.output_policy,
                &mut workspace,
                &token,
            )
            .expect_err("the base was retouched with another source");
        assert!(matches!(
            error,
            PipelineError::InvalidRecipe {
                field: "retouch",
                ..
            }
        ));
    }
    Ok(())
}

#[test]
fn crop_and_orientation_keep_the_spot_on_its_content() -> Result<(), Box<dyn Error>> {
    let frame = frame_with_blemish();
    let pipeline = CpuPipeline::default();
    let recipe = healed_recipe(RetouchMode::Heal);
    let full = pipeline.render(&frame, &recipe, RenderOptions::default())?;

    let mut cropped_recipe = recipe.clone();
    cropped_recipe.geometry.crop = Some(NormalizedCropRect {
        left: 0.25,
        top: 0.25,
        right: 0.75,
        bottom: 0.75,
    });
    let cropped = pipeline.render(&frame, &cropped_recipe, RenderOptions::default())?;
    for y in 0..cropped.image.height() {
        for x in 0..cropped.image.width() {
            assert_eq!(
                green(&cropped.image, x, y),
                green(&full.image, x + 32, y + 24),
                "{x},{y}"
            );
        }
    }

    let mut rotated_recipe = recipe;
    rotated_recipe.geometry.orientation_override = Some(Orientation::Rotate180);
    let rotated = pipeline.render(&frame, &rotated_recipe, RenderOptions::default())?;
    for y in 0..HEIGHT {
        for x in 0..WIDTH {
            assert_eq!(
                green(&rotated.image, x, y),
                green(&full.image, WIDTH - 1 - x, HEIGHT - 1 - y),
                "{x},{y}"
            );
        }
    }
    Ok(())
}
