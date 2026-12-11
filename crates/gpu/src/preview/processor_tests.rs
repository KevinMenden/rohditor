use rohditor_core::{CancellationToken, CpuPreviewWorkspace};
use rohditor_core::{CpuPipeline, DatabaseProvenance, LensProfileSummary, PreviewOptions};
use rohditor_edit::{CameraProfileSelection, HighlightMethod, NormalizedCropRect, ToneCurve};
use rohditor_raw::{RawDecoder, RawFrame, RawlerDecoder};

use crate::GpuPreviewError;
use crate::preview::frame::GpuPreviewFrame;
use crate::preview::parameters::{
    PARAMETER_WORDS, PROFILE_LOOK_TABLE_OFFSET_FLOATS, build_parameters,
};
use crate::preview::processor::GpuPreviewProcessor;
use crate::preview::readback::GpuDisplayReadback;
use crate::preview::test_support::{
    gpu_control_matrix, gpu_test_guard, gpu_test_processor, identity_color,
    standard_dynamic_recipe, synthetic_frame,
};
use crate::preview::upload::pack_rgba32f;
use crate::preview::upload::{GpuPreviewUpload, optics_provenance_matches};
use rohditor_color::{CHROMA_COMPRESS_EPSILON, CHROMA_COMPRESS_SEARCH_ITERATIONS};
use rohditor_core::{
    CorrectionComponents, DemosaicedBase, OpticsProvenance, OutputGeometry, OutputPolicy,
};
use rohditor_edit::{EditRecipe, LensProfileSelection, RenderingProfileSelection, WhiteBalance};
use rohditor_image::{DisplayColorSpace, Orientation};
use std::time::Duration;

#[test]
fn shader_parameters_match_the_cpu_orientation_and_transform_contract() {
    let mut recipe = EditRecipe::default();
    recipe.light.exposure_ev = 1.0;
    recipe.light.contrast = -0.5;
    recipe.light.highlights = 0.2;
    recipe.light.shadows = -0.3;
    recipe.light.whites = 0.1;
    recipe.light.blacks = -0.1;
    recipe.light.tone_curve = ToneCurve::through(&[[0.2, 0.25], [0.8, 0.77]]);
    recipe.light.channel_curves.red = ToneCurve::through(&[[0.4, 0.5]]);
    recipe.light.channel_curves.blue = ToneCurve::through(&[[0.6, 0.5]]);
    recipe.color.saturation = 1.25;
    recipe.color.vibrance = 0.4;
    recipe.geometry.orientation_override = Some(Orientation::Rotate90);
    let geometry =
        OutputGeometry::new(7, 5, Orientation::Rotate90, None).expect("full-frame geometry");
    let parameters = build_parameters(
        (7, 5),
        geometry,
        &recipe,
        OutputPolicy::ChromaCompressToSrgb,
        DisplayColorSpace::SRGB,
        &identity_color(),
    );
    assert_eq!(parameters[8], 1, "luminance curve is active");
    assert_eq!(parameters[9], 0b101, "red and blue curves are active");
    // Rotate90 on a 7x5 source reads source (y, 4 - x) for output (x, y).
    assert_eq!(
        parameters[160..172]
            .iter()
            .map(|&word| f32::from_bits(word))
            .collect::<Vec<_>>(),
        [0.0, 1.0, 0.0, 0.0, -1.0, 0.0, 4.0, 0.0, 0.0, 0.0, 1.0, 0.0]
    );
    assert_eq!(parameters[13..17], [7, 5, 5, 7]);
    assert_eq!(parameters[20], 1);
    assert_eq!(
        parameters[21],
        u32::from(rohditor_color::CHROMA_COMPRESS_ALGORITHM_VERSION)
    );
    assert_eq!(parameters[22], CHROMA_COMPRESS_SEARCH_ITERATIONS);
    assert_eq!(f32::from_bits(parameters[23]), CHROMA_COMPRESS_EPSILON);
    assert_eq!(parameters.len(), PARAMETER_WORDS);
    assert_eq!(f32::from_bits(parameters[24]), 1.0);
    assert_eq!(f32::from_bits(parameters[25]), 1.0);
    assert_eq!(f32::from_bits(parameters[26]), 1.0);
    assert_eq!(parameters[27], 0);
    assert_eq!(
        parameters[28..32],
        [1.0_f32.to_bits(), 0.0_f32.to_bits(), 0.0_f32.to_bits(), 0]
    );
    assert_eq!(f32::from_bits(parameters[0]), 2.0);
    assert_eq!(parameters[1], 1);
    assert_eq!(f32::from_bits(parameters[2]), 1.25);
    assert_eq!(f32::from_bits(parameters[3]), 0.4);
    assert_eq!(f32::from_bits(parameters[4]), 0.2);
    assert_eq!(f32::from_bits(parameters[7]), -0.1);
    assert_eq!(parameters[8], 1, "the tone curve is active");

    recipe.rendering.profile = RenderingProfileSelection::NEUTRAL;
    let neutral_geometry =
        OutputGeometry::new(7, 5, Orientation::Rotate90, None).expect("full-frame geometry");
    let neutral_parameters = build_parameters(
        (7, 5),
        neutral_geometry,
        &recipe,
        OutputPolicy::ClipToSrgb,
        DisplayColorSpace::SRGB,
        &identity_color(),
    );
    assert_eq!(neutral_parameters[1], 0);
    assert_eq!(neutral_parameters[20], 0);
    assert_eq!(neutral_parameters[21], 0);
}

#[test]
fn packs_rgb_rows_without_copying_padding() {
    let data = vec![
        0.0, 0.5, 1.0, 0.25, 0.75, 0.125, 99.0, 99.0, 99.0, 0.1, 0.2, 0.3, 0.4, 0.5, 0.6, 99.0,
        99.0, 99.0,
    ];
    let packed =
        pack_rgba32f(&data, 2, 2, 9, &CancellationToken::new()).expect("valid padded rows");
    assert_eq!(packed.len(), 16);
    assert_eq!(packed[0], 0.0);
    assert_eq!(packed[4], 0.25);
    assert_eq!(packed[8], 0.1);
    assert_eq!(packed[15], 1.0);
}

#[test]
fn source_upload_rejects_non_finite_values_and_preserves_near_neutral_hue() {
    let non_finite = [f32::NAN, 0.5, 0.5];
    assert!(pack_rgba32f(&non_finite, 1, 1, 3, &CancellationToken::new()).is_err());
    let near_neutral = [0.5001, 0.5, 0.5];
    let packed = pack_rgba32f(&near_neutral, 1, 1, 3, &CancellationToken::new())
        .expect("finite source should pack without quantization");
    assert_eq!(&packed[..3], &near_neutral);
    assert_ne!(packed[0], packed[1]);
}

#[test]
fn gpu_capability_predicate_supports_hsl_and_grading() {
    let mut recipe = EditRecipe::default();
    assert!(GpuPreviewProcessor::supports_recipe(&recipe));

    recipe.color.hsl.channels[0].hue = 0.1;
    assert!(GpuPreviewProcessor::supports_recipe(&recipe));

    recipe = EditRecipe::default();
    recipe.color.grading.highlights[2] = 0.1;
    assert!(GpuPreviewProcessor::supports_recipe(&recipe));
}

#[test]
fn gpu_capability_predicate_refuses_presence() {
    let mut recipe = EditRecipe::default();
    recipe.presence.texture = 0.1;
    assert!(!GpuPreviewProcessor::supports_recipe(&recipe));
    recipe.presence.texture = 0.0;
    assert!(GpuPreviewProcessor::supports_recipe(&recipe));
}

#[test]
fn clipped_reconstruction_upload_rejects_dynamic_white_balance() {
    let mut recipe = EditRecipe::default();
    recipe.raw.highlights.method = HighlightMethod::Clip;
    let frame = synthetic_frame(Orientation::Normal);
    let reconstructed = CpuPipeline::default()
        .prepare_preview_reconstruction(
            &frame,
            &recipe,
            PreviewOptions::default(),
            &CancellationToken::new(),
        )
        .expect("synthetic clipped reconstruction should develop");

    let upload =
        GpuPreviewUpload::from_reconstructed_preview(&reconstructed, recipe.color.white_balance)
            .expect("clipped camera-native source should pack");
    assert!(!upload.supports_dynamic_white_balance());
    assert_eq!(upload.white_balance(), recipe.color.white_balance);
    assert_eq!(upload.highlight_adjustments(), recipe.raw.highlights);

    let mut changed = recipe;
    changed.color.white_balance = WhiteBalance::ManualMultipliers {
        red: 1.2,
        green: 1.0,
        blue: 0.8,
    };
    assert!(matches!(
        GpuPreviewUpload::from_reconstructed_preview(&reconstructed, changed.color.white_balance),
        Err(GpuPreviewError::BaseMismatch { .. })
    ));
}

#[test]
fn opposed_reconstruction_upload_keeps_dynamic_white_balance() {
    let mut recipe = EditRecipe::default();
    recipe.raw.highlights.method = HighlightMethod::Opposed;
    let frame = synthetic_frame(Orientation::Normal);
    let reconstructed = CpuPipeline::default()
        .prepare_preview_reconstruction(
            &frame,
            &recipe,
            PreviewOptions::default(),
            &CancellationToken::new(),
        )
        .expect("synthetic Opposed reconstruction should develop");

    let upload =
        GpuPreviewUpload::from_reconstructed_preview(&reconstructed, recipe.color.white_balance)
            .expect("Opposed camera-native source should pack");
    assert!(upload.supports_dynamic_white_balance());

    let changed = WhiteBalance::ManualMultipliers {
        red: 1.2,
        green: 1.0,
        blue: 0.8,
    };
    let changed_upload = GpuPreviewUpload::from_reconstructed_preview(&reconstructed, changed)
        .expect("dynamic white balance should remain supported");
    assert_eq!(
        changed_upload.highlight_adjustments(),
        recipe.raw.highlights
    );
}

#[test]
#[ignore = "requires a locally available GPU; run cargo test -p rohditor-gpu -- --ignored"]
fn gpu_capture_sharpened_source_matches_cpu_and_rejects_stale_settings() {
    let _gpu_test_guard = gpu_test_guard();
    let Some(processor) = gpu_test_processor() else {
        return;
    };
    let frame = synthetic_frame(Orientation::Normal);
    let mut recipe = EditRecipe::default();
    recipe.capture_sharpening.enabled = true;
    let options = PreviewOptions {
        max_long_edge: 8,
        ..PreviewOptions::default()
    };
    let reconstructed = CpuPipeline::default()
        .prepare_preview_reconstruction(&frame, &recipe, options, &CancellationToken::new())
        .expect("capture sharpening fixture should succeed");
    let source = processor
        .upload_prepared(
            GpuPreviewUpload::from_reconstructed_preview_for_recipe(
                &reconstructed,
                &recipe,
                &CancellationToken::new(),
            )
            .expect("capture sharpening fixture should succeed"),
        )
        .expect("capture sharpening fixture should succeed");
    let gpu = processor
        .render(&source, &recipe, OutputPolicy::ClipToSrgb, None)
        .expect("capture sharpening fixture should succeed");
    assert_gpu_reconstructed_frame_matches_cpu(&processor, &frame, options, &recipe, &gpu);
    recipe.capture_sharpening.radius = 0.8;
    assert!(!source.matches_recipe(&recipe));
    assert!(!source.supports_white_balance_draft(&recipe));
    assert!(
        processor
            .render(&source, &recipe, OutputPolicy::ClipToSrgb, None)
            .is_err()
    );
    assert!(
        GpuPreviewUpload::from_reconstructed_preview_for_recipe(
            &reconstructed,
            &recipe,
            &CancellationToken::new()
        )
        .is_err()
    );
}

#[test]
#[ignore = "requires a locally available GPU"]
fn gpu_preview_matches_cpu_reference_for_every_exif_orientation() {
    let _gpu_test_guard = gpu_test_guard();
    let Some(processor) = gpu_test_processor() else {
        return;
    };
    let mut recipe = EditRecipe::default();
    recipe.light.exposure_ev = 0.8;
    recipe.light.contrast = -0.35;
    recipe.color.saturation = 1.4;
    for orientation in all_test_orientations() {
        let frame = synthetic_frame(orientation);
        let options = PreviewOptions {
            max_long_edge: 8,
            ..PreviewOptions::default()
        };
        let reconstructed = CpuPipeline::default()
            .prepare_preview_reconstruction(&frame, &recipe, options, &CancellationToken::new())
            .expect("synthetic reconstruction should develop");
        let source = processor
            .upload_prepared(
                GpuPreviewUpload::from_reconstructed_preview(
                    &reconstructed,
                    recipe.color.white_balance,
                )
                .expect("camera-native source upload should work"),
            )
            .expect("camera-native source should upload");
        let gpu = processor
            .render(&source, &recipe, OutputPolicy::ClipToSrgb, None)
            .expect("GPU preview should render");
        assert_gpu_reconstructed_frame_matches_cpu(&processor, &frame, options, &recipe, &gpu);
    }
}

#[test]
#[ignore = "requires a locally available GPU; run cargo test -p rohditor-gpu -- --ignored"]
fn gpu_chroma_compression_matches_cpu_reference() {
    let _gpu_test_guard = gpu_test_guard();
    let Some(processor) = gpu_test_processor() else {
        return;
    };
    let mut recipe = EditRecipe::default();
    recipe.light.exposure_ev = 2.0;
    recipe.color.saturation = 2.0;
    let frame = synthetic_frame(Orientation::Normal);
    let mut options = PreviewOptions {
        max_long_edge: 8,
        ..PreviewOptions::default()
    };
    options.render.output_policy = OutputPolicy::ChromaCompressToSrgb;
    let reconstructed = CpuPipeline::default()
        .prepare_preview_reconstruction(&frame, &recipe, options, &CancellationToken::new())
        .expect("synthetic reconstruction should develop");
    let source = processor
        .upload_prepared(
            GpuPreviewUpload::from_reconstructed_preview(
                &reconstructed,
                recipe.color.white_balance,
            )
            .expect("camera-native source upload should work"),
        )
        .expect("camera-native source should upload");
    let gpu = processor
        .render(&source, &recipe, OutputPolicy::ChromaCompressToSrgb, None)
        .expect("GPU chroma-compressed preview should render");
    assert_gpu_reconstructed_frame_matches_cpu(&processor, &frame, options, &recipe, &gpu);
}

/// A matrix profile for the synthetic fixture camera carrying a hue/sat map
/// and a look table with deliberately uneven, asymmetric deltas.
fn profile_with_tables(
    hue_sat_encoding: bool,
    look_value_divisions: u32,
) -> rohditor_camera_profile::MatrixCameraProfile {
    use rohditor_camera_profile::{
        CalibrationIlluminant, MatrixCalibration, MatrixCameraProfile, ProfileTable,
    };
    let table = |hue: u32, sat: u32, val: u32, srgb_encoded: bool, seed: f32| ProfileTable {
        hue_divisions: hue,
        sat_divisions: sat,
        val_divisions: val,
        srgb_encoded,
        deltas: (0..hue * sat * val)
            .map(|index| {
                let phase = index as f32 * 0.7 + seed;
                [
                    18.0 * phase.sin(),
                    1.0 + 0.35 * (phase * 1.3).cos(),
                    1.0 + 0.2 * (phase * 0.9).sin(),
                ]
            })
            .collect(),
    };
    MatrixCameraProfile {
        format_version: 1,
        source_sha256: "b".repeat(64),
        name: "GPU table fixture".to_owned(),
        camera_model: "GPU fixture".to_owned(),
        copyright: None,
        calibrations: vec![MatrixCalibration {
            illuminant: CalibrationIlluminant::D65,
            xyz_to_camera: [
                [3.2406, -1.5372, -0.4986],
                [-0.9689, 1.8758, 0.0415],
                [0.0557, -0.2040, 1.0570],
            ],
            forward_camera_to_xyz_d50: None,
            hue_sat_map: Some(table(12, 4, 1, hue_sat_encoding, 0.3)),
        }],
        look_table: Some(table(6, 3, look_value_divisions, false, 1.1)),
        tone_curve: None,
    }
}

#[test]
#[ignore = "requires a locally available GPU; run cargo test -p rohditor-gpu -- --ignored"]
fn gpu_profile_tables_match_cpu_reference_and_do_not_leak_between_renders() {
    let _gpu_test_guard = gpu_test_guard();
    let Some(processor) = gpu_test_processor() else {
        return;
    };
    let frame = synthetic_frame(Orientation::Normal);
    let options = PreviewOptions {
        max_long_edge: 16,
        ..PreviewOptions::default()
    };
    let plain = standard_dynamic_recipe();
    let mut recipes = Vec::new();
    for (hue_sat_encoding, look_value_divisions) in [(false, 1), (true, 3)] {
        let mut recipe = plain.clone();
        recipe.color.camera_profile = CameraProfileSelection::Matrix(profile_with_tables(
            hue_sat_encoding,
            look_value_divisions,
        ));
        recipes.push(recipe);
    }
    // The plain recipe is rendered last: stale table data from the earlier
    // renders must not affect a profile without tables.
    recipes.push(plain);
    for recipe in &recipes {
        let reconstructed = CpuPipeline::default()
            .prepare_preview_reconstruction(&frame, recipe, options, &CancellationToken::new())
            .expect("synthetic reconstruction should develop");
        let source = processor
            .upload_prepared(
                GpuPreviewUpload::from_reconstructed_preview(
                    &reconstructed,
                    recipe.color.white_balance,
                )
                .expect("camera-native source upload should work"),
            )
            .expect("camera-native source should upload");
        let gpu = processor
            .render(&source, recipe, OutputPolicy::ClipToSrgb, None)
            .expect("GPU preview with profile tables should render");
        let stats = gpu_reconstructed_frame_parity_stats(&processor, &frame, options, recipe, &gpu);
        assert!(
            stats.max_abs <= 2,
            "max CPU/GPU difference was {} sRGB codes (CPU {}, GPU {})",
            stats.max_abs,
            stats.max_cpu,
            stats.max_gpu
        );
    }
}

#[test]
fn shader_camera_chroma_fade_in_matches_the_cpu_stage() {
    let constant = format!(
        "CAMERA_CHROMA_FADE_IN: f32 = {}",
        rohditor_edit::CAMERA_CHROMA_FADE_IN
    );
    assert!(
        include_str!("../preview.wgsl").contains(&constant),
        "preview.wgsl lacks {constant}"
    );
}

#[test]
fn effects_shader_constants_and_words_match_the_cpu_stage() {
    let shader = include_str!("../effects.wgsl");
    for constant in [
        format!(
            "EFFECTS_VIGNETTE_STOPS: f32 = {:?}",
            rohditor_edit::VIGNETTE_STOPS
        ),
        format!(
            "EFFECTS_GRAIN_STOPS: f32 = {:?}",
            rohditor_edit::GRAIN_STOPS
        ),
        format!(
            "EFFECTS_GRAIN_REFERENCE_LONG_EDGE: f32 = {:?}",
            rohditor_edit::GRAIN_REFERENCE_LONG_EDGE
        ),
    ] {
        assert!(shader.contains(&constant), "effects.wgsl lacks {constant}");
    }
    let mut recipe = EditRecipe::default();
    recipe.effects.vignette.amount = -0.5;
    recipe.effects.grain.roughness = 0.75;
    let geometry = OutputGeometry::new(7, 5, Orientation::Normal, None).expect("geometry");
    let parameters = build_parameters(
        (7, 5),
        geometry,
        &recipe,
        OutputPolicy::ClipToSrgb,
        DisplayColorSpace::SRGB,
        &identity_color(),
    );
    assert_eq!(f32::from_bits(parameters[149]), -0.5);
    assert_eq!(f32::from_bits(parameters[156]), 0.75);
}

#[test]
fn shader_table_offset_matches_the_rust_buffer_layout() {
    assert!(include_str!("../preview.wgsl").contains(&format!(
        "PROFILE_LOOK_TABLE_OFFSET: u32 = {PROFILE_LOOK_TABLE_OFFSET_FLOATS}u"
    )));
}

#[test]
#[ignore = "requires a locally available GPU adapter; CPU rasterizers provide structural validation"]
fn gpu_shader_and_uniform_contract_validate_on_available_adapter() {
    let _gpu_test_guard = gpu_test_guard();
    let processor =
        gpu_test_processor().expect("the requested structural adapter should be accepted");
    assert_eq!(
        processor.parameters.size(),
        (PARAMETER_WORDS * size_of::<u32>()) as u64
    );
}

#[test]
#[ignore = "requires a locally available GPU; run cargo test -p rohditor-gpu -- --ignored"]
fn gpu_crop_matches_cpu_for_all_orientations_and_reuses_compatible_output_textures() {
    let _gpu_test_guard = gpu_test_guard();
    let Some(processor) = gpu_test_processor() else {
        return;
    };
    let options = PreviewOptions {
        max_long_edge: 8,
        ..PreviewOptions::default()
    };
    let base_recipe = EditRecipe::default();
    for orientation in all_test_orientations() {
        let frame = synthetic_frame(orientation);
        let reconstructed = CpuPipeline::default()
            .prepare_preview_reconstruction(
                &frame,
                &base_recipe,
                options,
                &CancellationToken::new(),
            )
            .expect("synthetic reconstruction should develop");
        let source = processor
            .upload_prepared(
                GpuPreviewUpload::from_reconstructed_preview_for_recipe(
                    &reconstructed,
                    &base_recipe,
                    &CancellationToken::new(),
                )
                .expect("camera-native source upload should work"),
            )
            .expect("camera-native source should upload");
        let mut recipe = EditRecipe::default();
        recipe.geometry.crop = Some(NormalizedCropRect {
            left: 0.125,
            top: 0.125,
            right: 0.625,
            bottom: 0.625,
        });
        let first = processor
            .render(&source, &recipe, OutputPolicy::ClipToSrgb, None)
            .expect("cropped GPU preview should render");
        assert_gpu_reconstructed_frame_matches_cpu(&processor, &frame, options, &recipe, &first);

        recipe.geometry.crop = Some(NormalizedCropRect {
            left: 0.25,
            top: 0.25,
            right: 0.75,
            bottom: 0.75,
        });
        let second = processor
            .render(&source, &recipe, OutputPolicy::ClipToSrgb, Some(first))
            .expect("shifted crop should render from the resident source");
        assert!(second.textures_reused());
        assert_gpu_reconstructed_frame_matches_cpu(&processor, &frame, options, &recipe, &second);
    }
}

#[test]
#[ignore = "requires a locally available GPU; run cargo test -p rohditor-gpu -- --ignored"]
fn gpu_straighten_matches_cpu_for_all_orientations_with_and_without_effects() {
    let _gpu_test_guard = gpu_test_guard();
    let Some(processor) = gpu_test_processor() else {
        return;
    };
    let options = PreviewOptions {
        max_long_edge: 48,
        ..PreviewOptions::default()
    };
    let base_recipe = EditRecipe::default();
    for orientation in all_test_orientations() {
        let frame = synthetic_frame(orientation);
        let reconstructed = CpuPipeline::default()
            .prepare_preview_reconstruction(
                &frame,
                &base_recipe,
                options,
                &CancellationToken::new(),
            )
            .expect("synthetic reconstruction should develop");
        let source = processor
            .upload_prepared(
                GpuPreviewUpload::from_reconstructed_preview_for_recipe(
                    &reconstructed,
                    &base_recipe,
                    &CancellationToken::new(),
                )
                .expect("camera-native source upload should work"),
            )
            .expect("camera-native source should upload");
        // The uncropped render is the oriented canvas the crop is fitted to.
        let canvas = processor
            .render(&source, &base_recipe, OutputPolicy::ClipToSrgb, None)
            .expect("GPU preview should render")
            .output_dimensions();
        let canvas = (canvas.0 as usize, canvas.1 as usize);
        for degrees in [-7.5, 3.25] {
            let mut recipe = EditRecipe::default();
            recipe.geometry = recipe.geometry.straightened(canvas, degrees);
            assert!(recipe.geometry.crop.is_some());
            let straightened = processor
                .render(&source, &recipe, OutputPolicy::ClipToSrgb, None)
                .expect("straightened GPU preview should render");
            assert_gpu_reconstructed_frame_matches_cpu(
                &processor,
                &frame,
                options,
                &recipe,
                &straightened,
            );
            recipe.effects.vignette.amount = -0.8;
            recipe.effects.grain.amount = 0.6;
            let with_effects = processor
                .render(&source, &recipe, OutputPolicy::ClipToSrgb, None)
                .expect("straightened GPU preview with effects should render");
            assert_gpu_reconstructed_frame_matches_cpu(
                &processor,
                &frame,
                options,
                &recipe,
                &with_effects,
            );
        }
    }
}

#[test]
#[ignore = "requires a locally available GPU; run cargo test -p rohditor-gpu -- --ignored"]
fn gpu_effects_match_cpu_on_the_crop_for_all_orientations() {
    let _gpu_test_guard = gpu_test_guard();
    let Some(processor) = gpu_test_processor() else {
        return;
    };
    let options = PreviewOptions {
        max_long_edge: 48,
        ..PreviewOptions::default()
    };
    let base_recipe = EditRecipe::default();
    let mut recipe = EditRecipe::default();
    recipe.geometry.crop = Some(NormalizedCropRect {
        left: 0.1,
        top: 0.2,
        right: 0.8,
        bottom: 0.9,
    });
    recipe.effects.vignette.amount = -0.9;
    recipe.effects.vignette.midpoint = 0.3;
    recipe.effects.vignette.roundness = 0.5;
    recipe.effects.vignette.highlights = 0.6;
    recipe.effects.grain.amount = 0.8;
    recipe.effects.grain.size = 0.0;
    recipe.effects.grain.roughness = 0.4;
    for orientation in all_test_orientations() {
        let frame = synthetic_frame(orientation);
        let reconstructed = CpuPipeline::default()
            .prepare_preview_reconstruction(
                &frame,
                &base_recipe,
                options,
                &CancellationToken::new(),
            )
            .expect("synthetic reconstruction should develop");
        let source = processor
            .upload_prepared(
                GpuPreviewUpload::from_reconstructed_preview_for_recipe(
                    &reconstructed,
                    &base_recipe,
                    &CancellationToken::new(),
                )
                .expect("camera-native source upload should work"),
            )
            .expect("camera-native source should upload");
        for brighten in [false, true] {
            if brighten {
                recipe.effects.vignette.amount = 0.6;
            }
            let frame_with_effects = processor
                .render(&source, &recipe, OutputPolicy::ClipToSrgb, None)
                .expect("GPU preview with effects should render");
            assert_gpu_reconstructed_frame_matches_cpu(
                &processor,
                &frame,
                options,
                &recipe,
                &frame_with_effects,
            );
        }
        recipe.effects.vignette.amount = -0.9;
    }
}

#[test]
#[ignore = "requires a locally available GPU; run cargo test -p rohditor-gpu -- --ignored"]
fn gpu_preview_control_matrix_reports_cpu_parity() {
    let _gpu_test_guard = gpu_test_guard();
    let Some(processor) = gpu_test_processor() else {
        return;
    };
    let controls = gpu_control_matrix();
    let options = PreviewOptions {
        max_long_edge: 16,
        ..PreviewOptions::default()
    };
    let base_recipe = standard_dynamic_recipe();
    let mut aggregate = vec![GpuParityStats::default(); controls.len()];
    let mut queue_samples = Vec::with_capacity(controls.len() * 8);
    let mut submission_samples = Vec::with_capacity(controls.len() * 8);

    for orientation in all_test_orientations() {
        let frame = synthetic_frame(orientation);
        let reconstructed = CpuPipeline::default()
            .prepare_preview_reconstruction(
                &frame,
                &base_recipe,
                options,
                &CancellationToken::new(),
            )
            .expect("synthetic reconstruction should develop");
        let source = processor
            .upload_prepared(
                GpuPreviewUpload::from_reconstructed_preview(&reconstructed, WhiteBalance::AsShot)
                    .expect("camera-native source upload should work"),
            )
            .expect("camera-native source should upload");
        let mut reusable = None;

        for (control_index, (label, recipe)) in controls.iter().enumerate() {
            let gpu = processor
                .render(&source, recipe, OutputPolicy::ClipToSrgb, reusable.take())
                .unwrap_or_else(|error| panic!("{label} should render: {error}"));
            processor
                .wait_for_queue()
                .expect("GPU control matrix dispatch should complete");
            let stats =
                gpu_reconstructed_frame_parity_stats(&processor, &frame, options, recipe, &gpu);
            assert!(
                stats.max_abs <= 2,
                "{label} orientation {orientation:?}: max CPU/GPU difference was {} sRGB codes at pixel {}, channel {} (CPU {}, GPU {}; mean {:.3})",
                stats.max_abs,
                stats.max_pixel,
                stats.max_channel,
                stats.max_cpu,
                stats.max_gpu,
                stats.mean_abs()
            );
            aggregate[control_index].merge(stats);
            queue_samples.push(
                gpu.queue_completion_time()
                    .expect("queue callback should publish a completion time"),
            );
            submission_samples.push(gpu.submission_time());
            reusable = Some(gpu);
        }
    }

    queue_samples.sort_unstable();
    submission_samples.sort_unstable();
    let queue_median = queue_samples[queue_samples.len() / 2];
    let queue_max = queue_samples.last().copied().unwrap_or(Duration::ZERO);
    let submission_median = submission_samples[submission_samples.len() / 2];
    for ((label, _), stats) in controls.iter().zip(&aggregate) {
        eprintln!(
            "GPU control parity: {label}, samples={}, max_abs={}, mean_abs={:.3}, over_two={}",
            stats.samples,
            stats.max_abs,
            stats.mean_abs(),
            stats.over_two,
        );
    }
    eprintln!(
        "GPU control matrix: {} controls x 8 orientations, queue median={:.3} ms, max={:.3} ms, encode+submit median={:.3} ms",
        controls.len(),
        queue_median.as_secs_f64() * 1_000.0,
        queue_max.as_secs_f64() * 1_000.0,
        submission_median.as_secs_f64() * 1_000.0,
    );
}

#[test]
#[ignore = "requires a locally available GPU; run cargo test -p rohditor-gpu -- --ignored"]
fn camera_native_gpu_source_applies_white_balance_without_reupload() {
    let _gpu_test_guard = gpu_test_guard();
    let Some(processor) = gpu_test_processor() else {
        return;
    };
    let frame = synthetic_frame(Orientation::Normal);
    let options = PreviewOptions {
        max_long_edge: 8,
        ..PreviewOptions::default()
    };
    let initial_recipe = standard_dynamic_recipe();
    let reconstructed = CpuPipeline::default()
        .prepare_preview_reconstruction(&frame, &initial_recipe, options, &CancellationToken::new())
        .expect("synthetic reconstruction should develop");
    let source = processor
        .upload_prepared(
            GpuPreviewUpload::from_reconstructed_preview(&reconstructed, WhiteBalance::AsShot)
                .expect("camera-native source upload should work"),
        )
        .expect("camera-native source should upload");
    let first = processor
        .render(&source, &initial_recipe, OutputPolicy::ClipToSrgb, None)
        .expect("initial GPU preview should render");
    let mut adjusted_recipe = standard_dynamic_recipe();
    adjusted_recipe.color.white_balance = WhiteBalance::ManualMultipliers {
        red: 0.75,
        green: 1.0,
        blue: 1.35,
    };
    adjusted_recipe.light.exposure_ev = 0.4;
    let second = processor
        .render(
            &source,
            &adjusted_recipe,
            OutputPolicy::ClipToSrgb,
            Some(first),
        )
        .expect("white balance should be a resident GPU edit");
    assert!(second.textures_reused());
    assert_gpu_reconstructed_frame_matches_cpu(
        &processor,
        &frame,
        options,
        &adjusted_recipe,
        &second,
    );
}

#[test]
#[ignore = "requires a locally available GPU; run cargo test -p rohditor-gpu -- --ignored"]
fn clipped_gpu_source_renders_an_interactive_white_balance_draft() {
    let _gpu_test_guard = gpu_test_guard();
    let Some(processor) = gpu_test_processor() else {
        return;
    };
    let frame = synthetic_frame(Orientation::Normal);
    let options = PreviewOptions {
        max_long_edge: 8,
        ..PreviewOptions::default()
    };
    let initial_recipe = EditRecipe::default();
    let reconstructed = CpuPipeline::default()
        .prepare_preview_reconstruction(&frame, &initial_recipe, options, &CancellationToken::new())
        .expect("synthetic clipped reconstruction should develop");
    let source = processor
        .upload_prepared(
            GpuPreviewUpload::from_reconstructed_preview_for_recipe(
                &reconstructed,
                &initial_recipe,
                &CancellationToken::new(),
            )
            .expect("clipped camera-native source should pack"),
        )
        .expect("clipped camera-native source should upload");
    let first = processor
        .render(&source, &initial_recipe, OutputPolicy::ClipToSrgb, None)
        .expect("initial clipped preview should render");

    let mut adjusted = initial_recipe;
    adjusted.color.white_balance = WhiteBalance::TemperatureTint {
        temperature: 5_000.0,
        tint: 0.05,
    };
    assert!(!source.matches_recipe(&adjusted));
    assert!(source.supports_white_balance_draft(&adjusted));
    let draft = processor
        .render_white_balance_draft(&source, &adjusted, OutputPolicy::ClipToSrgb, Some(first))
        .expect("white balance draft should render on the resident source");
    assert!(draft.textures_reused());
}

#[test]
#[ignore = "requires a locally available GPU; run cargo test -p rohditor-gpu -- --ignored"]
fn resident_gpu_source_accepts_downstream_edits_without_a_reupload() {
    let _gpu_test_guard = gpu_test_guard();
    let Some(processor) = gpu_test_processor() else {
        return;
    };
    let frame = synthetic_frame(Orientation::Normal);
    let initial_recipe = EditRecipe::default();
    let base = CpuPipeline::default()
        .prepare_preview_base(
            &frame,
            &initial_recipe,
            PreviewOptions {
                max_long_edge: 8,
                ..PreviewOptions::default()
            },
            &CancellationToken::new(),
        )
        .expect("synthetic base should develop");
    let source = processor
        .upload_base(&base)
        .expect("base upload should work");
    let first = processor
        .render(&source, &initial_recipe, OutputPolicy::ClipToSrgb, None)
        .expect("initial GPU preview should render");
    assert!(!first.textures_reused());
    let mut adjusted_recipe = EditRecipe::default();
    adjusted_recipe.light.exposure_ev = 1.1;
    adjusted_recipe.light.contrast = 0.3;
    adjusted_recipe.color.saturation = 0.8;
    let second = processor
        .render(
            &source,
            &adjusted_recipe,
            OutputPolicy::ClipToSrgb,
            Some(first),
        )
        .expect("resident source should render downstream edits");
    assert!(second.textures_reused());
    assert_gpu_frame_matches_cpu(&processor, &base, &adjusted_recipe, &second);
}

#[test]
#[ignore = "requires the private Sony ARW corpus and a GPU"]
fn private_arw_gpu_preview_matches_cpu_reference_within_two_srgb_codes() {
    let _gpu_test_guard = gpu_test_guard();
    let Some(processor) = gpu_test_processor() else {
        return;
    };
    let source = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../testdata/private/DSC00851.ARW");
    if !source.is_file() {
        eprintln!(
            "skipping private GPU parity test because {} is unavailable",
            source.display()
        );
        return;
    }
    let decoder = RawlerDecoder::default();
    let mut session = decoder.open(&source).expect("private ARW should open");
    let frame = session.decode().expect("private ARW should decode");
    let mut recipe = EditRecipe::default();
    recipe.light.exposure_ev = 0.65;
    recipe.light.contrast = -0.2;
    recipe.color.saturation = 1.15;
    recipe.color.white_balance = WhiteBalance::ManualMultipliers {
        red: 0.85,
        green: 1.0,
        blue: 1.15,
    };
    let options = PreviewOptions::default();
    let reconstructed = CpuPipeline::default()
        .prepare_preview_reconstruction(&frame, &recipe, options, &CancellationToken::new())
        .expect("private preview reconstruction should develop");
    let source = processor
        .upload_prepared(
            GpuPreviewUpload::from_reconstructed_preview(
                &reconstructed,
                recipe.color.white_balance,
            )
            .expect("private camera-native source should pack"),
        )
        .expect("private camera-native source should upload");
    let gpu = processor
        .render(&source, &recipe, OutputPolicy::ClipToSrgb, None)
        .expect("private GPU preview should render");
    let stats = gpu_reconstructed_frame_parity_stats(&processor, &frame, options, &recipe, &gpu);
    assert!(
        stats.max_abs <= 2,
        "private ARW maximum CPU/GPU difference was {} sRGB codes (mean {:.3})",
        stats.max_abs,
        stats.mean_abs()
    );
    eprintln!(
        "GPU private ARW parity: {}x{}, max_abs={}, mean_abs={:.3}, over_two={}",
        gpu.output_dimensions().0,
        gpu.output_dimensions().1,
        stats.max_abs,
        stats.mean_abs(),
        stats.over_two,
    );
}

#[test]
#[ignore = "requires the private Sony ARW corpus, the RawTherapee reference DCPs, and a GPU"]
fn private_arw_gpu_matches_cpu_with_a_real_adobe_dcp() {
    let _gpu_test_guard = gpu_test_guard();
    let Some(processor) = gpu_test_processor() else {
        return;
    };
    let root = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../testdata");
    let source = root.join("private/DSC00851.ARW");
    let dcp = root.join(
        "generated/reference/tools/rawtherapee/squashfs-root/usr/bin/dcpprofiles/SONY ILCE-6400.dcp",
    );
    if !source.is_file() || !dcp.is_file() {
        eprintln!("skipping real-DCP GPU parity: corpus or reference DCP is unavailable");
        return;
    }
    let profile = rohditor_camera_profile::parse_dcp_file(&dcp).expect("real DCP should parse");
    let decoder = RawlerDecoder::default();
    let frame = decoder
        .open(&source)
        .expect("private ARW should open")
        .decode()
        .expect("private ARW should decode");
    let options = PreviewOptions::default();
    for (label, selection) in [
        ("automatic", CameraProfileSelection::Automatic),
        ("real DCP", CameraProfileSelection::Matrix(profile)),
    ] {
        let mut recipe = EditRecipe::default();
        recipe.color.camera_profile = selection;
        let reconstructed = CpuPipeline::default()
            .prepare_preview_reconstruction(&frame, &recipe, options, &CancellationToken::new())
            .expect("private preview reconstruction should develop");
        let upload = processor
            .upload_prepared(
                GpuPreviewUpload::from_reconstructed_preview(
                    &reconstructed,
                    recipe.color.white_balance,
                )
                .expect("private camera-native source should pack"),
            )
            .expect("private camera-native source should upload");
        let gpu = processor
            .render(&upload, &recipe, OutputPolicy::ClipToSrgb, None)
            .expect("private GPU preview should render");
        let stats =
            gpu_reconstructed_frame_parity_stats(&processor, &frame, options, &recipe, &gpu);
        eprintln!(
            "{label}: max_abs={}, mean_abs={:.3}, over_two={}",
            stats.max_abs,
            stats.mean_abs(),
            stats.over_two
        );
        assert!(
            stats.max_abs <= 2,
            "{label}: GPU differs from the CPU reference"
        );
    }
}

#[test]
#[ignore = "requires the private Sony ARW corpus and a GPU"]
fn private_arw_gpu_control_matrix_reports_cpu_parity() {
    let _gpu_test_guard = gpu_test_guard();
    let Some(processor) = gpu_test_processor() else {
        return;
    };
    let path = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../testdata/private/DSC00851.ARW");
    if !path.is_file() {
        eprintln!(
            "skipping private GPU control matrix because {} is unavailable",
            path.display()
        );
        return;
    }
    let decoder = RawlerDecoder::default();
    let mut session = decoder.open(&path).expect("private ARW should open");
    let frame = session.decode().expect("private ARW should decode");
    let options = PreviewOptions::default();
    let base_recipe = standard_dynamic_recipe();
    let reconstructed = CpuPipeline::default()
        .prepare_preview_reconstruction(&frame, &base_recipe, options, &CancellationToken::new())
        .expect("private preview reconstruction should develop");
    let source = processor
        .upload_prepared(
            GpuPreviewUpload::from_reconstructed_preview(&reconstructed, WhiteBalance::AsShot)
                .expect("private camera-native source should pack"),
        )
        .expect("private camera-native source should upload");
    let controls = gpu_control_matrix();
    let mut aggregate = vec![GpuParityStats::default(); controls.len()];
    let mut queue_samples = Vec::with_capacity(controls.len());
    let mut submission_samples = Vec::with_capacity(controls.len());
    let mut reusable = None;

    for (control_index, (label, recipe)) in controls.iter().enumerate() {
        let gpu = processor
            .render(&source, recipe, OutputPolicy::ClipToSrgb, reusable.take())
            .unwrap_or_else(|error| panic!("{label} should render: {error}"));
        processor
            .wait_for_queue()
            .expect("private GPU control matrix dispatch should complete");
        let stats = gpu_reconstructed_frame_parity_stats(&processor, &frame, options, recipe, &gpu);
        assert!(
            stats.max_abs <= 2,
            "private {label}: max CPU/GPU difference was {} sRGB codes at pixel {}, channel {} (CPU {}, GPU {}; mean {:.3})",
            stats.max_abs,
            stats.max_pixel,
            stats.max_channel,
            stats.max_cpu,
            stats.max_gpu,
            stats.mean_abs()
        );
        aggregate[control_index].merge(stats);
        queue_samples.push(
            gpu.queue_completion_time()
                .expect("queue callback should publish a completion time"),
        );
        submission_samples.push(gpu.submission_time());
        reusable = Some(gpu);
    }

    queue_samples.sort_unstable();
    submission_samples.sort_unstable();
    for ((label, _), stats) in controls.iter().zip(&aggregate) {
        eprintln!(
            "GPU private control parity: {label}, samples={}, max_abs={}, mean_abs={:.3}, over_two={}",
            stats.samples,
            stats.max_abs,
            stats.mean_abs(),
            stats.over_two,
        );
    }
    eprintln!(
        "GPU private control matrix: {}x{}, {} controls, queue median={:.3} ms, max={:.3} ms, encode+submit median={:.3} ms",
        reusable
            .as_ref()
            .map_or(0, |frame| frame.output_dimensions().0),
        reusable
            .as_ref()
            .map_or(0, |frame| frame.output_dimensions().1),
        controls.len(),
        queue_samples[queue_samples.len() / 2].as_secs_f64() * 1_000.0,
        queue_samples
            .last()
            .map_or(0.0, |sample| sample.as_secs_f64() * 1_000.0),
        submission_samples[submission_samples.len() / 2].as_secs_f64() * 1_000.0,
    );
}

#[test]
#[ignore = "requires the private Sony ARW corpus and a GPU"]
fn private_arw_cached_gpu_adjustment_performance_is_reported() {
    let _gpu_test_guard = gpu_test_guard();
    let Some(processor) = gpu_test_processor() else {
        return;
    };
    let path = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../testdata/private/DSC00851.ARW");
    if !path.is_file() {
        eprintln!(
            "skipping private GPU measurement because {} is unavailable",
            path.display()
        );
        return;
    }
    let decoder = RawlerDecoder::default();
    let mut session = decoder.open(&path).expect("private ARW should open");
    let frame = session.decode().expect("private ARW should decode");
    let options = PreviewOptions::default();
    let base_recipe = standard_dynamic_recipe();
    let reconstructed = CpuPipeline::default()
        .prepare_preview_reconstruction(&frame, &base_recipe, options, &CancellationToken::new())
        .expect("private preview reconstruction should develop");
    let source = processor
        .upload_prepared(
            GpuPreviewUpload::from_reconstructed_preview(&reconstructed, WhiteBalance::AsShot)
                .expect("private camera-native source should pack"),
        )
        .expect("private camera-native source should upload");
    let mut gpu_frame = processor
        .render(&source, &base_recipe, OutputPolicy::ClipToSrgb, None)
        .expect("initial GPU preview should render");
    processor
        .wait_for_queue()
        .expect("initial GPU preview should complete");
    let mut samples = Vec::new();

    for index in 1..=40 {
        let mut recipe = standard_dynamic_recipe();
        recipe.color.white_balance = WhiteBalance::ManualMultipliers {
            red: 0.8 + index as f32 / 200.0,
            green: 1.0,
            blue: 1.2 - index as f32 / 200.0,
        };
        recipe.light.exposure_ev = index as f32 / 20.0 - 1.0;
        recipe.light.contrast = index as f32 / 80.0;
        recipe.color.saturation = 0.75 + index as f32 / 80.0;
        gpu_frame = processor
            .render(&source, &recipe, OutputPolicy::ClipToSrgb, Some(gpu_frame))
            .expect("cached GPU adjustment should render");
        processor
            .wait_for_queue()
            .expect("cached GPU adjustment should complete");
        assert!(gpu_frame.textures_reused());
        samples.push(
            gpu_frame
                .queue_completion_time()
                .expect("queue callback should publish a completion time"),
        );
    }

    samples.sort_unstable();
    let median = samples[samples.len() / 2];
    let worst = samples.last().copied().unwrap_or(Duration::ZERO);
    let resident_bytes = source
        .estimated_bytes()
        .saturating_add(gpu_frame.estimated_bytes());
    eprintln!(
        "GPU resident-source measurement: {}x{}, completion median={:.3} ms, max={:.3} ms, encode+submit={:.3} ms, textures={:.1} MiB",
        gpu_frame.output_dimensions().0,
        gpu_frame.output_dimensions().1,
        median.as_secs_f64() * 1_000.0,
        worst.as_secs_f64() * 1_000.0,
        gpu_frame.submission_time().as_secs_f64() * 1_000.0,
        resident_bytes as f64 / 1_048_576.0,
    );
}

fn assert_gpu_frame_matches_cpu(
    processor: &GpuPreviewProcessor,
    base: &DemosaicedBase,
    recipe: &EditRecipe,
    gpu: &GpuPreviewFrame,
) {
    let cpu = CpuPipeline::default()
        .render_preview_from_base(
            base,
            recipe,
            PreviewOptions::default().render.output_policy,
            &mut CpuPreviewWorkspace::default(),
            &CancellationToken::new(),
        )
        .expect("CPU reference should render")
        .image;
    let readback = processor
        .readback_display(gpu)
        .expect("GPU display texture should be readable for parity testing");
    let stats = measure_u8_parity((cpu.width(), cpu.height()), cpu.data(), &readback);
    assert!(
        stats.max_abs <= 2,
        "maximum CPU/GPU difference was {} sRGB codes (mean {:.3})",
        stats.max_abs,
        stats.mean_abs()
    );
}

fn assert_gpu_reconstructed_frame_matches_cpu(
    processor: &GpuPreviewProcessor,
    frame: &RawFrame,
    options: PreviewOptions,
    recipe: &EditRecipe,
    gpu: &GpuPreviewFrame,
) {
    let stats = gpu_reconstructed_frame_parity_stats(processor, frame, options, recipe, gpu);
    assert!(
        stats.max_abs <= 2,
        "maximum CPU/GPU difference was {} sRGB codes (mean {:.3})",
        stats.max_abs,
        stats.mean_abs()
    );
}

fn gpu_reconstructed_frame_parity_stats(
    processor: &GpuPreviewProcessor,
    frame: &RawFrame,
    options: PreviewOptions,
    recipe: &EditRecipe,
    gpu: &GpuPreviewFrame,
) -> GpuParityStats {
    let cpu = CpuPipeline::default()
        .render_preview(frame, recipe, options)
        .expect("CPU reference should render")
        .image;
    let readback = processor
        .readback_display(gpu)
        .expect("GPU display texture should be readable for parity testing");
    measure_u8_parity((cpu.width(), cpu.height()), cpu.data(), &readback)
}

#[derive(Debug, Default, Clone, Copy)]
struct GpuParityStats {
    max_abs: u8,
    max_pixel: u64,
    max_channel: u8,
    max_cpu: u8,
    max_gpu: u8,
    total_abs: u64,
    samples: u64,
    over_two: u64,
}

impl GpuParityStats {
    fn merge(&mut self, other: Self) {
        if other.max_abs > self.max_abs {
            self.max_abs = other.max_abs;
            self.max_pixel = other.max_pixel;
            self.max_channel = other.max_channel;
            self.max_cpu = other.max_cpu;
            self.max_gpu = other.max_gpu;
        }
        self.total_abs = self.total_abs.saturating_add(other.total_abs);
        self.samples = self.samples.saturating_add(other.samples);
        self.over_two = self.over_two.saturating_add(other.over_two);
    }

    fn mean_abs(self) -> f64 {
        if self.samples == 0 {
            0.0
        } else {
            self.total_abs as f64 / self.samples as f64
        }
    }
}

fn measure_u8_parity(
    dimensions: (usize, usize),
    cpu: &[u8],
    gpu: &GpuDisplayReadback,
) -> GpuParityStats {
    let pixel_count = dimensions
        .0
        .checked_mul(dimensions.1)
        .expect("test dimensions should fit");
    assert_eq!(cpu.len(), pixel_count * 3);
    assert_eq!(
        gpu.rgba.len(),
        pixel_count * 4,
        "GPU readback dimensions should match its byte length"
    );
    assert_eq!(
        (
            usize::try_from(gpu.width).expect("fits"),
            usize::try_from(gpu.height).expect("fits"),
        ),
        dimensions
    );
    let mut stats = GpuParityStats::default();
    for (pixel_index, (cpu_pixel, gpu_pixel)) in cpu
        .as_chunks::<3>()
        .0
        .iter()
        .zip(gpu.rgba.as_chunks::<4>().0.iter())
        .enumerate()
    {
        for channel in 0..3 {
            let difference = i16::from(cpu_pixel[channel]) - i16::from(gpu_pixel[channel]);
            let absolute = difference.unsigned_abs() as u8;
            if absolute > stats.max_abs {
                stats.max_abs = absolute;
                stats.max_pixel = pixel_index as u64;
                stats.max_channel = channel as u8;
                stats.max_cpu = cpu_pixel[channel];
                stats.max_gpu = gpu_pixel[channel];
            }
            stats.total_abs += u64::from(absolute);
            stats.samples += 1;
            if absolute > 2 {
                stats.over_two += 1;
            }
        }
    }
    stats
}

fn all_test_orientations() -> [Orientation; 8] {
    [
        Orientation::Normal,
        Orientation::HorizontalFlip,
        Orientation::Rotate180,
        Orientation::VerticalFlip,
        Orientation::Transpose,
        Orientation::Rotate90,
        Orientation::Transverse,
        Orientation::Rotate270,
    ]
}

#[test]
fn optics_source_provenance_must_match_the_requested_recipe() {
    let off = EditRecipe::default();
    assert!(optics_provenance_matches(None, &off.optics));

    let mut automatic = off.clone();
    automatic.optics.profile = LensProfileSelection::Automatic;
    assert!(!optics_provenance_matches(None, &automatic.optics));

    let provenance = test_optics_provenance();
    assert!(optics_provenance_matches(
        Some(&provenance),
        &automatic.optics
    ));

    let mut explicit = automatic.clone();
    explicit.optics.profile = LensProfileSelection::Lensfun {
        profile_id: provenance.profile.id.clone(),
    };
    assert!(optics_provenance_matches(
        Some(&provenance),
        &explicit.optics
    ));

    explicit.optics.profile = LensProfileSelection::Lensfun {
        profile_id: "lensfun:other".to_owned(),
    };
    assert!(!optics_provenance_matches(
        Some(&provenance),
        &explicit.optics
    ));

    explicit.optics.profile = LensProfileSelection::Automatic;
    explicit.optics.vignetting = false;
    assert!(!optics_provenance_matches(
        Some(&provenance),
        &explicit.optics
    ));
}

fn test_optics_provenance() -> OpticsProvenance {
    OpticsProvenance {
        profile: LensProfileSummary {
            id: "lensfun:fixture".to_owned(),
            camera: "Fixture camera".to_owned(),
            lens: "Fixture lens".to_owned(),
            mount: "Fixture mount".to_owned(),
            available: CorrectionComponents {
                distortion: true,
                vignetting: true,
                chromatic_aberration: true,
            },
        },
        database: DatabaseProvenance {
            source: "fixture".to_owned(),
            snapshot: "test".to_owned(),
            fingerprint: 1,
        },
        requested: CorrectionComponents {
            distortion: true,
            vignetting: true,
            chromatic_aberration: true,
        },
        applied: CorrectionComponents {
            distortion: true,
            vignetting: true,
            chromatic_aberration: true,
        },
        used_infinity_distance_fallback: false,
        scale: 1.0,
        content_fingerprint: 2,
    }
}
