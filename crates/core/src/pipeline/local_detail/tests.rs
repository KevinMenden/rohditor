use std::sync::Arc;

use rohditor_edit::{
    EdgeRefinement, LensProfileSelection, LinearGradient, MaskComponent, MaskLayer, MaskMode,
    MaskPoint, MaskShape, NoiseReduction,
};
use rohditor_image::{CameraColorMatrix, CameraMatrixOrigin, LinearRgbImage, Orientation};
use rohditor_raw::{
    CaptureMetadata, CfaPattern, EmbeddedCorrectionSource, EmbeddedLensCorrection, LevelPattern,
    PhotometricInterpretation, RadialCurve, RadialFrame, RawFileInfo,
};

use super::*;
use crate::CPU_WORKING_SET_LIMIT_BYTES;
use crate::base_render::LocalWork;

/// A Bayer frame with barrel distortion in its embedded lens corrections.
fn frame_of(width: usize, height: usize, mosaic: Vec<u16>) -> RawFrame {
    RawFrame {
        info: RawFileInfo {
            format: "synthetic".to_owned(),
            make: "Rohditor".to_owned(),
            model: "Memory fixture".to_owned(),
            clean_make: "Rohditor".to_owned(),
            clean_model: "Memory fixture".to_owned(),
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
            white_levels: vec![1_000.0],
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
            embedded_lens_correction: Some(EmbeddedLensCorrection {
                source: EmbeddedCorrectionSource::Dng,
                frame: RadialFrame::FrameCenter,
                distortion: Some(RadialCurve {
                    knots: vec![[0.0, 1.0], [1.0, 0.97]],
                }),
                chromatic_aberration: None,
                vignetting: None,
            }),
            baseline_exposure: None,
        },
        row_stride: width,
        mosaic: Arc::from(mosaic),
    }
}

fn full_size(width: usize, height: usize) -> PreviewOptions {
    PreviewOptions {
        max_long_edge: width.max(height),
        ..PreviewOptions::default()
    }
}

/// Noise reduction as on most photos.
fn recipe(optics: bool) -> EditRecipe {
    let mut recipe = EditRecipe {
        noise_reduction: NoiseReduction {
            chroma: 0.5,
            luminance: 0.3,
            ..NoiseReduction::default()
        },
        ..EditRecipe::default()
    };
    if optics {
        recipe.optics.profile = LensProfileSelection::Embedded;
    }
    recipe
}

/// `recipe` with other strengths of luminance noise reduction, as its mask layers set them.
fn variants(recipe: &EditRecipe, count: usize) -> Vec<EditRecipe> {
    (0..count)
        .map(|index| {
            let mut variant = recipe.clone();
            variant.noise_reduction.luminance = 0.6 + 0.1 * index as f32;
            variant
        })
        .collect()
}

#[test]
fn full_size_copies_of_large_photos_fit_the_working_set() {
    let choose = |(width, height): (usize, usize), optics, defringe, copies| {
        let frame = frame_of(width, height, vec![0; width * height]);
        let mut recipe = recipe(optics);
        if defringe {
            recipe.defringe.purple_amount = 0.5;
        }
        let variants = variants(&recipe, copies);
        CopyPlan::choose(
            &frame,
            &recipe,
            full_size(width, height),
            &variants,
            &Default::default(),
            LocalWorkHeld::UntilAdjusted,
        )
    };
    let (mp_48, mp_61) = ((8_000, 6_000), (9_600, 6_376));
    for (size, copies, expected) in [
        (mp_48, 1, CopyPlan::KeepSource),
        (mp_48, 2, CopyPlan::KeepSource),
        (mp_48, 3, CopyPlan::Compact),
        (mp_61, 1, CopyPlan::KeepSource),
        (mp_61, 2, CopyPlan::Compact),
        (mp_61, 3, CopyPlan::BlendInPlace),
    ] {
        for (optics, defringe) in [(false, false), (true, false), (false, true), (true, true)] {
            let chosen = choose(size, optics, defringe, copies);
            assert!(
                chosen.as_ref().is_ok_and(|(plan, peak)| {
                    *plan == expected && *peak <= CPU_WORKING_SET_LIMIT_BYTES
                }),
                "{size:?}, {copies} copies, optics {optics}, defringe {defringe}: {chosen:?}"
            );
        }
    }
}

#[test]
fn large_photos_with_local_detail_and_presence_fit_the_working_set() {
    let choose = |(width, height): (usize, usize), copies, local_work| {
        let frame = frame_of(width, height, vec![0; width * height]);
        let mut recipe = recipe(false);
        recipe.presence.texture = 0.4;
        recipe.presence.clarity = 0.5;
        recipe.presence.dehaze = 0.3;
        let variants = variants(&recipe, copies);
        CopyPlan::choose(
            &frame,
            &recipe,
            full_size(width, height),
            &variants,
            &Default::default(),
            local_work,
        )
    };
    let (mp_48, mp_61) = ((8_000, 6_000), (9_600, 6_376));
    for (size, copies) in [(mp_48, 3), (mp_61, 2), (mp_61, 3)] {
        let chosen = choose(size, copies, LocalWorkHeld::UntilAdjusted);
        assert!(
            chosen
                .as_ref()
                .is_ok_and(|(_, peak)| *peak <= CPU_WORKING_SET_LIMIT_BYTES),
            "{size:?}, {copies} copies with presence: {chosen:?}"
        );
    }
}

#[test]
fn the_plan_leaves_room_for_the_render_after_it() {
    let plan = |(width, height): (usize, usize), clarity, local_work| {
        let frame = frame_of(width, height, vec![0; width * height]);
        let mut recipe = recipe(false);
        recipe.presence.clarity = clarity;
        CopyPlan::choose(
            &frame,
            &recipe,
            full_size(width, height),
            &variants(&recipe, 1),
            &Default::default(),
            local_work,
        )
        .expect("fits")
        .0
    };
    use LocalWorkHeld::{ThroughOutput, UntilAdjusted};
    let (mp_45, mp_55) = ((8_256, 5_504), (9_100, 6_067));
    // An export releases its copy before presence runs, so clarity keeps the source even at 55 MP.
    assert_eq!(plan(mp_45, 0.0, UntilAdjusted), CopyPlan::KeepSource);
    assert_eq!(plan(mp_45, 0.5, UntilAdjusted), CopyPlan::KeepSource);
    assert_eq!(plan(mp_55, 0.5, UntilAdjusted), CopyPlan::KeepSource);
    // A 1:1 view holds the copy through output and presence, so clarity pushes 55 MP to compact.
    assert_eq!(plan(mp_55, 0.5, ThroughOutput), CopyPlan::Compact);
}

#[test]
fn the_planned_render_is_the_memory_estimate_of_the_render_without_its_small_parts() {
    let (width, height) = (60, 40);
    let frame = frame_of(width, height, vec![400; width * height]);
    let mut recipe = recipe(false);
    recipe.presence.clarity = 0.5;
    recipe.local.layers.push(refined_layer());
    recipe.local.layers[0].settings.presence.texture = 0.3;

    let token = CancellationToken::new();
    let base = prepare_base(
        &CpuPipeline::default(),
        &frame,
        &recipe,
        full_size(width, height),
        &crate::local_detail_variants(&recipe),
        LocalWorkHeld::ThroughOutput,
        &token,
    )
    .expect("base");
    let local = base
        .local_work(&recipe, &Default::default(), &token)
        .expect("local work");
    let raw = size_of_val(&*frame.mosaic);
    let held = raw + size_of_val(base.image.data()) + local.bytes();
    let refine = size_of_val(base.image.data())
        + images_bytes(&base.local_detail)
        + crate::cpu::refine_peak_bytes(&recipe, width, height);
    let planned = LocalWork::planned_render_bytes(
        &recipe,
        &Default::default(),
        (width, height),
        raw,
        images_bytes(&base.local_detail),
        false,
    );
    let actual_peak = held.max(refine);
    assert!(planned <= actual_peak, "{planned} > {actual_peak}");
    assert!(
        actual_peak - planned < plan::SMALL_PARTS_BYTES,
        "{actual_peak} {planned}"
    );

    // The same for an export, which releases the mask layers' work before presence.
    let planned = LocalWork::planned_render_bytes(
        &recipe,
        &Default::default(),
        (width, height),
        raw,
        images_bytes(&base.local_detail),
        true,
    );
    let held = raw + size_of_val(base.image.data()) + local.until_adjusted_bytes();
    let actual_peak = held.max(refine);
    assert!(planned <= actual_peak, "{planned} > {actual_peak}");
    assert!(
        actual_peak - planned < plan::SMALL_PARTS_BYTES,
        "{actual_peak} {planned}"
    );
}

#[test]
fn the_blend_in_place_plan_covers_what_developing_a_copy_holds() {
    // Large enough that a plane is far more than the rows of every thread.
    let (width, height) = (200, 200);
    let frame = frame_of(width, height, vec![400; width * height]);
    let mut recipe = recipe(false);
    let mut layer = refined_layer();
    layer.settings.presence.texture = 0.3;
    layer.settings.presence.clarity = 0.2;
    layer.settings.presence.dehaze = 0.1;
    recipe.local.layers.push(layer);

    let token = CancellationToken::new();
    let base = prepare_base(
        &CpuPipeline::default(),
        &frame,
        &recipe,
        full_size(width, height),
        &crate::local_detail_variants(&recipe),
        LocalWorkHeld::ThroughOutput,
        &token,
    )
    .expect("base");
    let local = base
        .local_work(&recipe, &Default::default(), &token)
        .expect("local work");
    let stage = local.stage.as_ref().expect("an active layer");

    let plane = width * height * size_of::<f32>();
    assert_eq!(stage.presence_offsets_bytes(), 3 * plane);
    let image = size_of_val(base.image.data());
    let planned = plan::planned_blend_held_bytes(image, plane).expect("planned");
    let held = plan::blend_held_bytes(image, stage);
    assert!(held <= planned, "{held} > {planned}");
    // Nothing of the size of the offset planes is counted that the plan leaves out.
    let uncounted = held - (planned - plan::SMALL_PARTS_BYTES);
    assert!(uncounted < 3 * plane, "{uncounted}");
}

/// Edges and noise, so that every detail filter changes something.
fn detailed_mosaic(width: usize, height: usize) -> Vec<u16> {
    let mut state = 0x2545_f491_u32;
    (0..width * height)
        .map(|index| {
            state ^= state << 13;
            state ^= state >> 17;
            state ^= state << 5;
            let edge = if (index % width / 11 + index / width / 17).is_multiple_of(2) {
                250
            } else {
                0
            };
            300 + edge + (state % 61) as u16
        })
        .collect()
}

fn bits(image: &LinearRgbImage<f32>) -> Vec<u32> {
    image.data().iter().map(|value| value.to_bits()).collect()
}

#[test]
fn compact_copies_are_the_same_up_to_rounding_and_the_base_is_bit_identical() {
    let (width, height) = (120, 90);
    let frame = frame_of(width, height, detailed_mosaic(width, height));
    let recipe = recipe(true);
    let variants = variants(&recipe, 2);
    let develop_with = |plan| {
        develop(
            &CpuPipeline::default(),
            &frame,
            &recipe,
            full_size(width, height),
            &variants,
            plan,
            &CancellationToken::new(),
        )
        .expect("base")
    };
    let kept = develop_with(CopyPlan::KeepSource);
    let compact = develop_with(CopyPlan::Compact);
    assert!(bits(&kept.image) == bits(&compact.image));

    let image_bytes = size_of_val(kept.image.data());
    assert_eq!(images_bytes(&kept.local_detail), 2 * image_bytes);
    assert_eq!(images_bytes(&compact.local_detail), image_bytes);
    let row = |base: &DemosaicedBase, copy: usize, y| {
        base.local_detail[copy]
            .pixels()
            .row(y, &mut Vec::new())
            .to_vec()
    };
    for y in 0..height {
        for copy in 0..2 {
            for (full, half) in row(&kept, copy, y).iter().zip(row(&compact, copy, y)) {
                assert!((full - half).abs() <= full.abs() / 2048.0);
            }
        }
        // Rounding is far below what tells the copies apart.
        assert_ne!(row(&compact, 0, y), row(&compact, 1, y));
    }
}

#[test]
fn a_copy_developed_with_little_memory_left_is_bit_identical() {
    let (width, height) = (120, 900);
    let frame = frame_of(width, height, detailed_mosaic(width, height));
    let mut recipe = recipe(true);
    recipe.false_color.steps = 1;
    recipe.capture_sharpening.enabled = true;
    let token = CancellationToken::new();
    let source = prepare_camera_source(
        &CpuPipeline::default(),
        &frame,
        &recipe,
        full_size(width, height),
        false,
        &token,
    )
    .expect("source");

    let image_bytes = width * height * 3 * size_of::<f32>();
    let raw_bytes = size_of_val(&*frame.mosaic);
    // `left` is what remains next to the RAW and the image being developed.
    let develop = |left: usize| {
        let held = CPU_WORKING_SET_LIMIT_BYTES - left - raw_bytes - image_bytes;
        // The capture shares its image with `source` before it writes to its own.
        let captured = source
            .clone()
            .capture_cpu_beside(held - image_bytes, &token)
            .expect("capture");
        let scratch = captured.detail_scratch_bytes();
        let developed = complete_camera_source(None, captured, held, &token).expect("optics");
        let optics = developed.optics_output_bytes;
        let base = prepare_demosaiced_preview_owned(developed, &recipe, &token).expect("base");
        (base.image, scratch, optics)
    };
    let (roomy, whole_scratch, whole_optics) = develop(100 * image_bytes);
    let (tight, strip_scratch, plane) = develop(image_bytes);
    assert!(strip_scratch <= image_bytes && image_bytes < whole_scratch);
    assert_eq!((whole_optics, plane), (image_bytes, image_bytes / 3));
    assert!(bits(&roomy) == bits(&tight));
}

/// A mask layer with edge refinement and noise reduction of its own.
fn refined_layer() -> MaskLayer {
    let mut layer = MaskLayer {
        refine: EdgeRefinement {
            strength: 1.0,
            ..EdgeRefinement::default()
        },
        id: 0,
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
        settings: Default::default(),
    };
    layer.settings.detail.luminance_noise = 0.4;
    layer
}

#[test]
fn an_export_keeps_no_mask_layer_work_after_the_adjustments() {
    let (width, height) = (60, 40);
    let frame = frame_of(width, height, vec![400; width * height]);
    let mut recipe = recipe(false);
    recipe.local.layers.push(refined_layer());

    let token = CancellationToken::new();
    let mut base = prepare_base(
        &CpuPipeline::default(),
        &frame,
        &recipe,
        full_size(width, height),
        &crate::local_detail_variants(&recipe),
        LocalWorkHeld::UntilAdjusted,
        &token,
    )
    .expect("base");
    let local = base
        .local_work(&recipe, &Default::default(), &token)
        .expect("local work");
    let plane = width * height * size_of::<f32>();
    // The image and its copy, and the refined mask plane that the base keeps for other renders.
    assert_eq!(base.buffer_bytes(), 7 * plane);
    base.release_local_work(local);
    assert_eq!(base.buffer_bytes(), 3 * plane);
}

#[test]
fn blend_in_place_matches_keep_source_within_rounding() {
    let (width, height) = (127, 83);
    let frame = frame_of(width, height, detailed_mosaic(width, height));
    let mut recipe = recipe(true);
    recipe.presence.texture = 0.25;
    recipe.presence.clarity = 0.3;
    recipe.presence.dehaze = 0.2;

    let make_layer = |id, x0, x1, opacity, luminance_noise, refine, exposure, clarity| {
        let mut layer = MaskLayer {
            id,
            name: String::new(),
            enabled: true,
            opacity,
            components: vec![MaskComponent {
                mode: MaskMode::Add,
                invert: false,
                shape: MaskShape::Linear(LinearGradient {
                    start: MaskPoint { x: x0, y: 0.2 },
                    end: MaskPoint { x: x1, y: 0.8 },
                }),
            }],
            refine: if refine {
                EdgeRefinement {
                    strength: 0.7,
                    ..EdgeRefinement::default()
                }
            } else {
                EdgeRefinement::default()
            },
            settings: Default::default(),
        };
        layer.settings.detail.luminance_noise = luminance_noise;
        layer.settings.exposure_ev = exposure;
        layer.settings.presence.clarity = clarity;
        layer
    };
    // Overlapping layers in order A, B, A to verify sequential blending weights.
    recipe.local.layers = vec![
        make_layer(1, 0.1, 0.9, 0.8, 0.6, true, 0.2, 0.15),
        make_layer(2, 0.2, 0.8, 0.5, 0.9, false, -0.1, 0.0),
        make_layer(3, 0.4, 1.0, 0.6, 0.6, true, 0.0, -0.1),
    ];

    let options = full_size(width, height);
    let variant_settings = crate::local_detail_variants(&recipe);
    assert_eq!(variant_settings.len(), 2);
    let variant_recipes: Vec<EditRecipe> = variant_settings
        .iter()
        .map(|settings| recipe.with_detail_settings(*settings))
        .collect();
    let pipeline = CpuPipeline::default();
    let token = CancellationToken::new();

    let render = |plan| {
        let mut base = if plan == CopyPlan::BlendInPlace {
            develop_blend_in_place(
                &pipeline,
                &frame,
                &recipe,
                options,
                &variant_recipes,
                &token,
            )
            .expect("blend in place")
        } else {
            develop(
                &pipeline,
                &frame,
                &recipe,
                options,
                &variant_recipes,
                plan,
                &token,
            )
            .expect("keep source")
        };
        let local = base
            .local_work(&recipe, &Default::default(), &token)
            .expect("local work");
        let local_presence = crate::cpu::apply_per_pixel_adjustments(
            &mut base.image,
            &recipe,
            local.stage.as_ref(),
            crate::cpu::Rendition::Sdr,
            &pipeline.assets,
            &token,
        )
        .expect("per-pixel");
        base.release_local_work(local);
        crate::cpu::apply_post_per_pixel_adjustments(
            &mut base.image,
            &recipe,
            local_presence.as_ref(),
            &pipeline.assets,
            &token,
        )
        .expect("post-per-pixel");
        base.image
    };

    let kept = render(CopyPlan::KeepSource);
    let blended = render(CopyPlan::BlendInPlace);
    let max_diff = kept
        .data()
        .iter()
        .zip(blended.data())
        .map(|(a, b)| (a - b).abs())
        .fold(0.0_f32, f32::max);
    assert!(
        max_diff <= 1.0e-5,
        "BlendInPlace diverged from KeepSource by {max_diff}"
    );
}
