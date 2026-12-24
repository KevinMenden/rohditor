use super::*;
use crate::coordinator::test_support::{fixture_plugin_recipe, fixture_plugin_set};
use crate::preview_cache::test_support::frame;
use rohditor_camera_profile::{CalibrationIlluminant, MatrixCalibration, MatrixCameraProfile};
use rohditor_core::{
    CorrectionComponents, OpticsProvenance, OutputPolicy, WHITE_BALANCE_ALGORITHM_VERSION,
};
use rohditor_edit::{
    HighlightMethod, LensProfileSelection, RenderingProfileSelection, WhiteBalance,
};

use super::super::keys::{OpticsKey, WhiteBalanceKey};

#[test]
fn spatial_cache_reuses_demosaic_capture_and_recomputes_after_eviction() {
    let mut frame = frame();
    frame.info.color_matrices = vec![rohditor_image::CameraColorMatrix {
        illuminant: "D65".into(),
        values: vec![1.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 1.0],
        origin: rohditor_image::CameraMatrixOrigin::DecoderDatabase,
    }];
    let frame = Arc::new(frame);
    let pipeline = CpuPipeline::default();
    let token = rohditor_core::CancellationToken::new();
    let mut recipe = EditRecipe::default();
    recipe.raw.highlights.method = HighlightMethod::Clip;
    recipe.capture_sharpening.enabled = true;
    let mut options = PreviewOptions::default();
    let mut cache = PreviewCache::default();
    let keys = PreviewCacheKeys::new(1, &frame, &recipe, options);
    cache.prepare(&keys, &frame);
    let first = cache
        .prepare_spatial(&pipeline, &frame, &recipe, options, &keys, false, &token)
        .expect("initial spatial source");
    assert!(!first.timings().demosaic.is_zero());
    recipe.capture_sharpening.amount = 0.8;
    let keys = PreviewCacheKeys::new(1, &frame, &recipe, options);
    cache.prepare(&keys, &frame);
    let changed = cache
        .prepare_spatial(&pipeline, &frame, &recipe, options, &keys, false, &token)
        .expect("capture edit");
    assert!(changed.timings().demosaic.is_zero());
    assert!(!changed.timings().capture_sharpening.is_zero());
    options.max_long_edge = 3;
    let keys = PreviewCacheKeys::new(1, &frame, &recipe, options);
    cache.prepare(&keys, &frame);
    let reduced = cache
        .prepare_spatial(&pipeline, &frame, &recipe, options, &keys, false, &token)
        .expect("reduction edit");
    assert!(reduced.timings().demosaic.is_zero());
    assert!(reduced.timings().capture_sharpening.is_zero());
    recipe.optics.distortion = !recipe.optics.distortion;
    let keys = PreviewCacheKeys::new(1, &frame, &recipe, options);
    cache.prepare(&keys, &frame);
    let optics_only = cache
        .prepare_spatial(&pipeline, &frame, &recipe, options, &keys, false, &token)
        .expect("optics-only edit");
    assert!(optics_only.timings().demosaic.is_zero());
    assert!(optics_only.timings().capture_sharpening.is_zero());
    cache.clear_document(1);
    cache.prepare(&keys, &frame);
    let rebuilt = cache
        .prepare_spatial(&pipeline, &frame, &recipe, options, &keys, false, &token)
        .expect("evicted source");
    assert!(!rebuilt.timings().demosaic.is_zero());
    assert_eq!(rebuilt.image().data(), reduced.image().data());
    recipe.color.white_balance = WhiteBalance::ManualMultipliers {
        red: 1.6,
        green: 1.0,
        blue: 1.3,
    };
    let keys = PreviewCacheKeys::new(1, &frame, &recipe, options);
    cache.prepare(&keys, &frame);
    let changed = cache
        .prepare_spatial(&pipeline, &frame, &recipe, options, &keys, false, &token)
        .expect("Clip WB change");
    assert!(!changed.timings().demosaic.is_zero());
    assert!(changed.matches_highlight_recipe(&recipe));
    let keys = PreviewCacheKeys::new(2, &frame, &recipe, options);
    cache.prepare(&keys, &frame);
    token.cancel();
    assert!(matches!(
        cache.prepare_spatial(&pipeline, &frame, &recipe, options, &keys, false, &token),
        Err(rohditor_core::PipelineError::Cancelled)
    ));
}

#[test]
fn retouch_spots_invalidate_the_base_but_not_the_reconstruction() {
    let frame = frame();
    let mut recipe = EditRecipe::default();
    let options = PreviewOptions::default();
    let original = PreviewCacheKeys::new(1, &frame, &recipe, options);
    recipe.retouch.spots.push(rohditor_edit::RetouchSpot {
        mode: rohditor_edit::RetouchMode::Heal,
        points: vec![rohditor_edit::MaskPoint { x: 0.3, y: 0.6 }],
        radius: 0.05,
        feather: 0.5,
        opacity: 1.0,
        source_offset: rohditor_edit::MaskPoint { x: 0.2, y: 0.0 },
    });
    let spotted = PreviewCacheKeys::new(1, &frame, &recipe, options);
    assert_eq!(spotted.reconstructed, original.reconstructed);
    assert_ne!(spotted.demosaiced, original.demosaiced);
    // Moving the source is a new base too ...
    recipe.retouch.spots[0].source_offset.y = 0.1;
    let moved = PreviewCacheKeys::new(1, &frame, &recipe, options);
    assert_ne!(moved.demosaiced, spotted.demosaiced);
    // ... while a slider on top of the spots keeps it.
    recipe.light.exposure_ev = 0.5;
    let brighter = PreviewCacheKeys::new(1, &frame, &recipe, options);
    assert_eq!(brighter.demosaiced, moved.demosaiced);
    assert_ne!(brighter.adjusted, moved.adjusted);
}

#[test]
fn plugin_reload_and_removal_invalidate_only_adjusted_output() {
    let frame = Arc::new(frame());
    let recipe = fixture_plugin_recipe();
    let options = PreviewOptions::default();
    let first = PreviewCacheKeys::new_for_pipeline(
        1,
        &frame,
        &recipe,
        options,
        &CpuPipeline::default().with_plugins(fixture_plugin_set()),
    );
    let reloaded = PreviewCacheKeys::new_for_pipeline(
        1,
        &frame,
        &recipe,
        options,
        &CpuPipeline::default().with_plugins(fixture_plugin_set()),
    );
    let removed =
        PreviewCacheKeys::new_for_pipeline(1, &frame, &recipe, options, &CpuPipeline::default());

    for other in [&reloaded, &removed] {
        assert_eq!(first.decoded, other.decoded);
        assert_eq!(first.reconstructed, other.reconstructed);
        assert_eq!(first.demosaiced, other.demosaiced);
        assert_eq!(first.plugin_input, other.plugin_input);
        assert_ne!(first.adjusted, other.adjusted);
    }
    assert_ne!(reloaded.adjusted, removed.adjusted);
}

#[test]
fn edge_refinement_of_a_mask_invalidates_the_adjusted_output() {
    let frame = frame();
    let options = PreviewOptions::default();
    let mut recipe = EditRecipe::default();
    recipe.local.layers.push(rohditor_edit::MaskLayer {
        refine: Default::default(),
        id: 1,
        name: String::new(),
        enabled: true,
        opacity: 1.0,
        components: vec![rohditor_edit::MaskComponent {
            mode: rohditor_edit::MaskMode::Add,
            invert: false,
            shape: rohditor_edit::MaskShape::Linear(rohditor_edit::LinearGradient {
                start: rohditor_edit::MaskPoint { x: 0.2, y: 0.5 },
                end: rohditor_edit::MaskPoint { x: 0.8, y: 0.5 },
            }),
        }],
        settings: rohditor_edit::LocalSettings {
            exposure_ev: 1.0,
            ..Default::default()
        },
    });
    let plain = PreviewCacheKeys::new(1, &frame, &recipe, options);
    recipe.local.layers[0].refine.strength = 0.5;
    let refined = PreviewCacheKeys::new(1, &frame, &recipe, options);
    assert_eq!(plain.demosaiced, refined.demosaiced);
    assert_ne!(plain.adjusted, refined.adjusted);
}

#[test]
fn presence_invalidates_only_adjusted_output() {
    let frame = frame();
    let recipe = EditRecipe::default();
    let options = PreviewOptions::default();
    let original = PreviewCacheKeys::new(1, &frame, &recipe, options);
    for index in 0..3 {
        let mut changed = recipe.clone();
        match index {
            0 => changed.presence.texture = 0.5,
            1 => changed.presence.clarity = 0.5,
            _ => changed.presence.dehaze = 0.5,
        }
        let keys = PreviewCacheKeys::new(1, &frame, &changed, options);
        assert_eq!(keys.decoded, original.decoded);
        assert_eq!(keys.reconstructed, original.reconstructed);
        assert_eq!(keys.demosaiced, original.demosaiced);
        assert_ne!(keys.adjusted, original.adjusted);
    }
}

#[test]
fn hsl_and_grading_invalidate_only_adjusted_output() {
    let frame = frame();
    let recipe = EditRecipe::default();
    let options = PreviewOptions::default();
    let original = PreviewCacheKeys::new(1, &frame, &recipe, options);
    for index in 0..33 {
        let mut changed = recipe.clone();
        match index {
            0..24 => {
                let band = &mut changed.color.hsl.channels[index / 3];
                match index % 3 {
                    0 => band.hue = 0.5,
                    1 => band.saturation = 0.5,
                    _ => band.luminance = 0.5,
                }
            }
            24..27 => changed.color.grading.shadows[index - 24] = 0.5,
            27..30 => changed.color.grading.midtones[index - 27] = 0.5,
            _ => changed.color.grading.highlights[index - 30] = 0.5,
        }
        let keys = PreviewCacheKeys::new(1, &frame, &changed, options);
        assert_eq!(keys.decoded, original.decoded);
        assert_eq!(keys.reconstructed, original.reconstructed);
        assert_eq!(keys.demosaiced, original.demosaiced);
        assert_ne!(keys.adjusted, original.adjusted);
    }
}

#[test]
fn a_lut_invalidates_only_adjusted_output_and_only_while_it_is_loaded() {
    let frame = frame();
    let options = PreviewOptions::default();
    let keys = |recipe: &EditRecipe, pipeline: &CpuPipeline| {
        PreviewCacheKeys::new_for_pipeline(1, &frame, recipe, options, pipeline)
    };
    let mut recipe = EditRecipe::default();
    let without = CpuPipeline::default();
    let original = keys(&recipe, &without);
    recipe.lut = Some(rohditor_edit::LutLook {
        name: "Film".to_owned(),
        content_hash: "ab".repeat(32),
        amount: 0.5,
    });
    assert_eq!(keys(&recipe, &without), original);

    let cube = format!("LUT_3D_SIZE 2\n{}", "0 0 0\n".repeat(8));
    let lut = rohditor_lut::CubeLut::parse(cube.as_bytes()).expect("valid file");
    let luts = rohditor_core::LutSet::default().with_lut("ab".repeat(32), Arc::new(lut));
    let with = CpuPipeline::default().with_luts(luts);
    let half = keys(&recipe, &with);
    assert_eq!(half.demosaiced, original.demosaiced);
    assert_ne!(half.adjusted, original.adjusted);
    recipe.lut.as_mut().expect("set above").amount = 0.6;
    assert_ne!(keys(&recipe, &with).adjusted, half.adjusted);
}

#[test]
fn black_and_white_invalidates_only_adjusted_output_and_only_while_on() {
    let frame = frame();
    let options = PreviewOptions::default();
    let keys = |recipe: &EditRecipe| PreviewCacheKeys::new(1, &frame, recipe, options);
    let mut recipe = EditRecipe::default();
    let original = keys(&recipe);
    recipe.color.black_and_white.mixer[5] = -0.4;
    assert_eq!(keys(&recipe), original, "the amounts are parked while off");
    recipe.color.black_and_white.enabled = true;
    let on = keys(&recipe);
    assert_eq!(on.demosaiced, original.demosaiced);
    assert_ne!(on.adjusted, original.adjusted);
    recipe.color.black_and_white.mixer[2] = 0.3;
    assert_ne!(keys(&recipe).adjusted, on.adjusted);
}

#[test]
fn capture_settings_invalidate_reconstruction_and_downstream_but_retain_raw() {
    let frame = frame();
    let options = PreviewOptions::default();
    let mut recipe = EditRecipe::default();
    let off = PreviewCacheKeys::new(1, &frame, &recipe, options);
    recipe.capture_sharpening.radius = 0.8;
    assert_eq!(off, PreviewCacheKeys::new(1, &frame, &recipe, options));
    recipe.capture_sharpening.enabled = true;
    let on = PreviewCacheKeys::new(1, &frame, &recipe, options);
    assert_eq!(off.decoded, on.decoded);
    assert_ne!(off.reconstructed, on.reconstructed);
    for field in 0..3 {
        let mut changed = recipe.clone();
        match field {
            0 => changed.capture_sharpening.amount = 0.7,
            1 => changed.capture_sharpening.radius = 0.9,
            _ => changed.capture_sharpening.noise_protection = 0.8,
        }
        let keys = PreviewCacheKeys::new(1, &frame, &changed, options);
        assert_eq!(keys.decoded, on.decoded);
        assert_ne!(keys.reconstructed, on.reconstructed);
        assert_ne!(keys.demosaiced, on.demosaiced);
        assert_ne!(keys.adjusted, on.adjusted);
    }
    recipe.light.exposure_ev = 1.0;
    let creative = PreviewCacheKeys::new(1, &frame, &recipe, options);
    assert_eq!(creative.reconstructed, on.reconstructed);
    assert_eq!(creative.demosaiced, on.demosaiced);
    assert_ne!(creative.adjusted, on.adjusted);
}

#[test]
fn noise_reduction_invalidates_reconstruction_and_downstream_but_retain_raw() {
    let frame = frame();
    let options = PreviewOptions::default();
    let mut recipe = EditRecipe::default();
    let off = PreviewCacheKeys::new(1, &frame, &recipe, options);
    let on = {
        recipe.noise_reduction.chroma = 0.4;
        PreviewCacheKeys::new(1, &frame, &recipe, options)
    };
    assert_eq!(off.decoded, on.decoded);
    assert_ne!(off.reconstructed, on.reconstructed);
    assert_ne!(off.demosaiced, on.demosaiced);
    assert_ne!(off.adjusted, on.adjusted);
    recipe.noise_reduction.chroma = 0.6;
    let stronger = PreviewCacheKeys::new(1, &frame, &recipe, options);
    assert_ne!(on.reconstructed, stronger.reconstructed);
    // The texture setting only matters while luminance reduction is on.
    recipe.noise_reduction.luminance_detail = 0.9;
    let parked = PreviewCacheKeys::new(1, &frame, &recipe, options);
    assert_eq!(stronger.reconstructed, parked.reconstructed);
    recipe.noise_reduction.luminance = 0.3;
    let luminance = PreviewCacheKeys::new(1, &frame, &recipe, options);
    assert_ne!(parked.reconstructed, luminance.reconstructed);
    recipe.noise_reduction.luminance_detail = 0.2;
    let texture = PreviewCacheKeys::new(1, &frame, &recipe, options);
    assert_ne!(luminance.reconstructed, texture.reconstructed);
    recipe.noise_reduction.luminance = 0.0;
    recipe.noise_reduction.luminance_detail = 0.5;
    // Downstream-only edits keep the captured source.
    recipe.light.exposure_ev = 1.0;
    let creative = PreviewCacheKeys::new(1, &frame, &recipe, options);
    assert_eq!(creative.reconstructed, stronger.reconstructed);
    assert_eq!(creative.demosaiced, stronger.demosaiced);
    assert_ne!(creative.adjusted, stronger.adjusted);
}

#[test]
fn false_color_invalidates_reconstruction_and_downstream_but_retains_raw() {
    let frame = frame();
    let options = PreviewOptions::default();
    let mut recipe = EditRecipe::default();
    let off = PreviewCacheKeys::new(1, &frame, &recipe, options);
    recipe.false_color.steps = 2;
    let on = PreviewCacheKeys::new(1, &frame, &recipe, options);
    assert_eq!(off.decoded, on.decoded);
    assert_ne!(off.reconstructed, on.reconstructed);
    assert_ne!(off.demosaiced, on.demosaiced);
    assert_ne!(off.adjusted, on.adjusted);
    recipe.false_color.steps = 3;
    let more = PreviewCacheKeys::new(1, &frame, &recipe, options);
    assert_ne!(on.reconstructed, more.reconstructed);
    // Downstream-only edits keep the captured source.
    recipe.light.exposure_ev = 1.0;
    let creative = PreviewCacheKeys::new(1, &frame, &recipe, options);
    assert_eq!(creative.reconstructed, more.reconstructed);
    assert_eq!(creative.demosaiced, more.demosaiced);
    assert_ne!(creative.adjusted, more.adjusted);
}

#[test]
fn noise_reduction_recomputes_only_the_detail_stage() {
    let mut frame = frame();
    frame.info.color_matrices = vec![rohditor_image::CameraColorMatrix {
        illuminant: "D65".into(),
        values: vec![1.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 1.0],
        origin: rohditor_image::CameraMatrixOrigin::DecoderDatabase,
    }];
    let frame = Arc::new(frame);
    let pipeline = CpuPipeline::default();
    let token = rohditor_core::CancellationToken::new();
    let options = PreviewOptions::default();
    let mut cache = PreviewCache::default();
    let mut recipe = EditRecipe::default();
    let prepare = |recipe: &EditRecipe, cache: &mut PreviewCache| {
        let keys = PreviewCacheKeys::new(1, &frame, recipe, options);
        cache.prepare(&keys, &frame);
        cache
            .prepare_spatial(&pipeline, &frame, recipe, options, &keys, false, &token)
            .expect("spatial source")
    };
    let off = prepare(&recipe, &mut cache);
    assert!(off.timings().chroma_noise_reduction.is_zero());
    assert!(off.timings().luminance_noise_reduction.is_zero());
    recipe.noise_reduction.chroma = 0.5;
    let on = prepare(&recipe, &mut cache);
    assert!(on.timings().demosaic.is_zero(), "demosaic is reused");
    assert!(!on.timings().chroma_noise_reduction.is_zero(), "NR ran");
    assert!(on.detail().is_some_and(|d| d.noise_reduction.is_some()));
    // Same settings again, and a downstream edit: the captured source stays.
    recipe.light.exposure_ev = 0.5;
    let creative = prepare(&recipe, &mut cache);
    assert!(creative.timings().demosaic.is_zero());
    assert!(creative.timings().chroma_noise_reduction.is_zero());
    recipe.noise_reduction.chroma = 0.7;
    let stronger = prepare(&recipe, &mut cache);
    assert!(!stronger.timings().chroma_noise_reduction.is_zero());
    // Luminance reduction joins the same cached stage.
    recipe.noise_reduction.luminance = 0.4;
    let luminance = prepare(&recipe, &mut cache);
    assert!(luminance.timings().demosaic.is_zero(), "demosaic is reused");
    assert!(
        luminance
            .detail()
            .and_then(|d| d.noise_reduction)
            .is_some_and(|n| n.luminance == 0.4)
    );
    // False color runs first in the same stage and is reused like the rest.
    recipe.false_color.steps = 2;
    let false_color = prepare(&recipe, &mut cache);
    assert!(
        false_color.timings().demosaic.is_zero(),
        "demosaic is reused"
    );
    assert!(
        !false_color.timings().false_color.is_zero(),
        "false color ran"
    );
    assert!(
        false_color
            .detail()
            .is_some_and(|d| d.false_color.is_some())
    );
    recipe.light.exposure_ev = 0.25;
    let creative = prepare(&recipe, &mut cache);
    assert!(creative.timings().false_color.is_zero());
    // Defringe runs after optics: it re-runs alone, on the cached capture.
    recipe.defringe.purple_amount = 0.5;
    let defringe = prepare(&recipe, &mut cache);
    assert!(defringe.timings().demosaic.is_zero(), "demosaic is reused");
    assert!(
        defringe.timings().false_color.is_zero(),
        "capture is reused"
    );
    assert!(!defringe.timings().defringe.is_zero(), "defringe ran");
    recipe.defringe.purple_amount = 0.9;
    let stronger = prepare(&recipe, &mut cache);
    assert!(
        stronger.timings().false_color.is_zero(),
        "capture is reused"
    );
    assert!(!stronger.timings().defringe.is_zero());
}

#[test]
fn defringe_invalidates_the_reconstruction_but_not_the_captured_detail() {
    let frame = frame();
    let options = PreviewOptions::default();
    let mut recipe = EditRecipe::default();
    let off = PreviewCacheKeys::new(1, &frame, &recipe, options);
    recipe.defringe.green_amount = 0.4;
    let on = PreviewCacheKeys::new(1, &frame, &recipe, options);
    assert_eq!(off.decoded, on.decoded);
    assert_ne!(off.reconstructed, on.reconstructed);
    assert_ne!(off.demosaiced, on.demosaiced);
    assert_ne!(off.adjusted, on.adjusted);
    // The capture cache is keyed on the detail steps alone.
    assert_eq!(off.reconstructed.detail, on.reconstructed.detail);
    // The parked range of a color that is off does not matter...
    recipe.defringe.purple_hue = [100.0, 150.0];
    let parked = PreviewCacheKeys::new(1, &frame, &recipe, options);
    assert_eq!(on.reconstructed, parked.reconstructed);
    // ...but an active color's range does.
    recipe.defringe.green_hue = [100.0, 150.0];
    let moved = PreviewCacheKeys::new(1, &frame, &recipe, options);
    assert_ne!(on.reconstructed, moved.reconstructed);
}

fn keys(recipe: &EditRecipe) -> PreviewCacheKeys {
    PreviewCacheKeys::new(7, &frame(), recipe, PreviewOptions::default())
}

fn keys_with_output_policy(recipe: &EditRecipe, output_policy: OutputPolicy) -> PreviewCacheKeys {
    let mut options = PreviewOptions::default();
    options.render.output_policy = output_policy;
    PreviewCacheKeys::new(7, &frame(), recipe, options)
}

#[test]
fn highlight_cache_key_tracks_only_the_dependencies_of_reconstruction() {
    let mut off = EditRecipe::default();
    off.raw.highlights.method = HighlightMethod::Off;
    let mut off_wb = off.clone();
    off_wb.color.white_balance = WhiteBalance::ManualMultipliers {
        red: 1.2,
        green: 1.0,
        blue: 0.8,
    };
    let off_keys = keys(&off);
    let off_wb_keys = keys(&off_wb);
    assert_eq!(off_keys.reconstructed, off_wb_keys.reconstructed);
    assert_ne!(off_keys.demosaiced, off_wb_keys.demosaiced);

    let mut off_threshold = off.clone();
    off_threshold.raw.highlights.clip.threshold = 1.25;
    assert_eq!(off_keys.reconstructed, keys(&off_threshold).reconstructed);

    let mut clip = off.clone();
    clip.raw.highlights.method = HighlightMethod::Clip;
    let clip_keys = keys(&clip);
    assert_ne!(off_keys.reconstructed, clip_keys.reconstructed);

    let same_clip_keys = keys(&clip);
    assert_eq!(clip_keys.reconstructed, same_clip_keys.reconstructed);

    let mut clip_wb = clip.clone();
    clip_wb.color.white_balance = off_wb.color.white_balance;
    assert_ne!(clip_keys.reconstructed, keys(&clip_wb).reconstructed);

    let mut clip_threshold = clip.clone();
    clip_threshold.raw.highlights.clip.threshold = 1.25;
    assert_ne!(clip_keys.reconstructed, keys(&clip_threshold).reconstructed);

    let mut opposed = off.clone();
    opposed.raw.highlights.method = HighlightMethod::Opposed;
    let opposed_keys = keys(&opposed);
    assert_ne!(clip_keys.reconstructed, opposed_keys.reconstructed);
    assert_ne!(off_keys.reconstructed, opposed_keys.reconstructed);
    assert_eq!(opposed_keys.reconstructed, keys(&opposed).reconstructed);
    assert_eq!(
        opposed_keys.reconstructed,
        keys(&{
            let mut changed_wb = opposed.clone();
            changed_wb.color.white_balance = off_wb.color.white_balance;
            changed_wb
        })
        .reconstructed
    );
    let mut opposed_threshold = opposed;
    opposed_threshold.raw.highlights.opposed.detection_threshold = 1.25;
    assert_ne!(
        opposed_keys.reconstructed,
        keys(&opposed_threshold).reconstructed
    );
}

#[test]
fn rendering_profile_invalidates_only_adjusted_pixels_and_keys_process_version() {
    let standard = EditRecipe::default();
    let mut neutral = standard.clone();
    neutral.rendering.profile = RenderingProfileSelection::RohditorNeutral;

    let standard_keys = keys(&standard);
    let neutral_keys = keys(&neutral);
    assert_eq!(standard_keys.decoded, neutral_keys.decoded);
    assert_eq!(standard_keys.reconstructed, neutral_keys.reconstructed);
    assert_eq!(standard_keys.demosaiced, neutral_keys.demosaiced);
    assert_ne!(standard_keys.adjusted, neutral_keys.adjusted);

    let mut future_process = standard;
    future_process.rendering.profile = RenderingProfileSelection::RohditorStandard {
        process_version: rohditor_edit::ROHDITOR_STANDARD_PROCESS_VERSION + 1,
    };
    assert_ne!(
        standard_keys.adjusted,
        keys(&future_process).adjusted,
        "pixel-producing process versions must not share adjusted cache entries"
    );
}

#[test]
fn fitted_camera_look_invalidates_adjusted_pixels_only_for_the_matched_profile() {
    let mut matched = EditRecipe::default();
    matched.rendering.profile = RenderingProfileSelection::MATCHED;
    let unfitted = keys(&matched);

    let mut fitted = matched.clone();
    fitted.rendering.camera_tone = Some(rohditor_edit::CameraTone {
        knots: vec![[0.0, 0.0], [0.5, 0.6], [1.0, 1.0]],
    });
    let fitted_keys = keys(&fitted);
    assert_eq!(unfitted.demosaiced, fitted_keys.demosaiced);
    assert_ne!(unfitted.adjusted, fitted_keys.adjusted);

    // Standard ignores a stored look, so it must keep sharing its entry.
    let mut standard = fitted.clone();
    standard.rendering.profile = RenderingProfileSelection::STANDARD;
    assert_eq!(
        keys(&standard).adjusted,
        keys(&EditRecipe::default()).adjusted
    );
}

#[test]
fn output_gamut_policy_invalidates_only_adjusted_pixels_and_keys_version() {
    let recipe = EditRecipe::default();
    let clip = keys_with_output_policy(&recipe, OutputPolicy::ClipToSrgb);
    let compressed = keys_with_output_policy(&recipe, OutputPolicy::ChromaCompressToSrgb);
    assert_eq!(clip.decoded, compressed.decoded);
    assert_eq!(clip.reconstructed, compressed.reconstructed);
    assert_eq!(clip.demosaiced, compressed.demosaiced);
    assert_ne!(clip.adjusted, compressed.adjusted);
    assert_eq!(
        compressed.adjusted.output_policy_version,
        Some(rohditor_core::CHROMA_COMPRESS_ALGORITHM_VERSION)
    );
}

#[test]
fn optics_cache_key_tracks_profile_plan_database_and_capture_inputs() {
    let mut recipe = EditRecipe::default();
    recipe.optics.profile = LensProfileSelection::Automatic;
    let provenance = optics_provenance(11, 22, 1.25, true);
    let base = OpticsKey::from_frame_recipe(&frame(), &recipe, Some(11), Some(&provenance));

    let mut changed_database = provenance.clone();
    changed_database.database.fingerprint = 12;
    assert_ne!(
        base,
        OpticsKey::from_frame_recipe(&frame(), &recipe, Some(12), Some(&changed_database),)
    );

    let mut changed_plan = provenance.clone();
    changed_plan.content_fingerprint = 23;
    assert_ne!(
        base,
        OpticsKey::from_frame_recipe(&frame(), &recipe, Some(11), Some(&changed_plan),)
    );

    let mut changed_flags = recipe.clone();
    changed_flags.optics.vignetting = false;
    assert_ne!(
        base,
        OpticsKey::from_frame_recipe(&frame(), &changed_flags, Some(11), Some(&provenance),)
    );

    let mut changed_capture = frame();
    changed_capture.info.capture.focal_length = Some(rohditor_raw::RationalValue {
        numerator: 35,
        denominator: 1,
    });
    assert_ne!(
        base,
        OpticsKey::from_frame_recipe(&changed_capture, &recipe, Some(11), Some(&provenance),)
    );

    let mut changed_aperture = frame();
    changed_aperture.info.capture.aperture = Some(rohditor_raw::RationalValue {
        numerator: 28,
        denominator: 10,
    });
    assert_ne!(
        base,
        OpticsKey::from_frame_recipe(&changed_aperture, &recipe, Some(11), Some(&provenance),)
    );

    let mut changed_focus = frame();
    changed_focus.info.capture.focus_distance = Some(rohditor_raw::RationalValue {
        numerator: 10,
        denominator: 1,
    });
    assert_ne!(
        base,
        OpticsKey::from_frame_recipe(&changed_focus, &recipe, Some(11), Some(&provenance),)
    );

    let mut changed_scale = provenance.clone();
    changed_scale.scale = 1.5;
    assert_ne!(
        base,
        OpticsKey::from_frame_recipe(&frame(), &recipe, Some(11), Some(&changed_scale),)
    );

    let mut changed_fallback = provenance.clone();
    changed_fallback.used_infinity_distance_fallback = false;
    assert_ne!(
        base,
        OpticsKey::from_frame_recipe(&frame(), &recipe, Some(11), Some(&changed_fallback),)
    );

    let mut changed_algorithm = base.clone();
    changed_algorithm.algorithm_version += 1;
    assert_ne!(base, changed_algorithm);

    let mut explicit = recipe;
    explicit.optics.profile = LensProfileSelection::Lensfun {
        profile_id: "lensfun:fixture:explicit".to_owned(),
    };
    assert_ne!(
        base,
        OpticsKey::from_frame_recipe(&frame(), &explicit, Some(11), Some(&provenance),)
    );
}

fn optics_provenance(
    database_fingerprint: u64,
    content_fingerprint: u64,
    scale: f32,
    fallback: bool,
) -> OpticsProvenance {
    OpticsProvenance {
        profile: LensProfileSummary {
            id: "lensfun:fixture".to_owned(),
            camera: "Camera".to_owned(),
            lens: "Lens".to_owned(),
            mount: "Mount".to_owned(),
            available: CorrectionComponents {
                distortion: true,
                vignetting: true,
                chromatic_aberration: true,
            },
        },
        database: DatabaseProvenance {
            source: "fixture".to_owned(),
            snapshot: "test".to_owned(),
            fingerprint: database_fingerprint,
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
        used_infinity_distance_fallback: fallback,
        scale,
        content_fingerprint,
    }
}

#[test]
fn profile_cache_dependencies_follow_the_clip_temperature_exception() {
    let first = camera_profile(0.0, 'a');
    let second = camera_profile(0.1, 'b');

    let mut automatic = EditRecipe::default();
    automatic.raw.highlights.method = HighlightMethod::Off;
    let mut selected = automatic.clone();
    selected.color.camera_profile = rohditor_edit::CameraProfileSelection::Matrix(first.clone());
    assert_eq!(
        keys(&automatic).reconstructed,
        keys(&selected).reconstructed,
    );
    assert_ne!(keys(&automatic).demosaiced, keys(&selected).demosaiced);

    let mut selected_other = selected.clone();
    selected_other.color.camera_profile =
        rohditor_edit::CameraProfileSelection::Matrix(second.clone());
    assert_eq!(
        keys(&selected).reconstructed,
        keys(&selected_other).reconstructed,
    );
    assert_ne!(keys(&selected).demosaiced, keys(&selected_other).demosaiced);

    automatic.raw.highlights.method = HighlightMethod::Clip;
    automatic.color.white_balance = WhiteBalance::AsShot;
    selected = automatic.clone();
    selected.color.camera_profile = rohditor_edit::CameraProfileSelection::Matrix(first.clone());
    selected_other = selected.clone();
    selected_other.color.camera_profile =
        rohditor_edit::CameraProfileSelection::Matrix(second.clone());
    assert_eq!(
        keys(&selected).reconstructed,
        keys(&selected_other).reconstructed,
    );

    // #67: Opposed is the only camera-native reconstruction left; the
    // former LocalRatios/Opposed loop is this direct check.
    let mut dynamic = EditRecipe::default();
    dynamic.raw.highlights.method = HighlightMethod::Opposed;
    dynamic.color.white_balance = WhiteBalance::TemperatureTint {
        temperature: 5_500.0,
        tint: 0.1,
    };
    let mut dynamic_other = dynamic.clone();
    dynamic.color.camera_profile = rohditor_edit::CameraProfileSelection::Matrix(first.clone());
    dynamic_other.color.camera_profile =
        rohditor_edit::CameraProfileSelection::Matrix(second.clone());
    assert_eq!(
        keys(&dynamic).reconstructed,
        keys(&dynamic_other).reconstructed,
        "Opposed should reuse camera-native RGB"
    );

    let mut clipped_temperature = EditRecipe::default();
    clipped_temperature.raw.highlights.method = HighlightMethod::Clip;
    clipped_temperature.color.white_balance = WhiteBalance::TemperatureTint {
        temperature: 5_500.0,
        tint: 0.1,
    };
    clipped_temperature.color.camera_profile = rohditor_edit::CameraProfileSelection::Matrix(first);
    let mut clipped_temperature_other = clipped_temperature.clone();
    clipped_temperature_other.color.camera_profile =
        rohditor_edit::CameraProfileSelection::Matrix(second);
    assert_ne!(
        keys(&clipped_temperature).reconstructed,
        keys(&clipped_temperature_other).reconstructed,
    );
}

#[test]
fn temperature_tint_cache_keys_carry_the_conversion_version() {
    let mut recipe = EditRecipe::default();
    recipe.color.white_balance = WhiteBalance::TemperatureTint {
        temperature: 5_500.0,
        tint: 0.1,
    };
    assert!(matches!(
        keys(&recipe).demosaiced.white_balance,
        WhiteBalanceKey::TemperatureTint {
            algorithm_version: WHITE_BALANCE_ALGORITHM_VERSION,
            ..
        }
    ));
    recipe.raw.highlights.method = HighlightMethod::Clip;
    assert!(matches!(
        keys(&recipe).reconstructed.highlight,
        HighlightKey::Clip {
            white_balance_algorithm_version: WHITE_BALANCE_ALGORITHM_VERSION,
            ..
        }
    ));
}

fn camera_profile(matrix_offset: f32, digest: char) -> MatrixCameraProfile {
    MatrixCameraProfile {
        format_version: 1,
        source_sha256: digest.to_string().repeat(64),
        name: "Cache profile".to_owned(),
        camera_model: "Rohditor cache fixture".to_owned(),
        copyright: None,
        calibrations: vec![MatrixCalibration {
            illuminant: CalibrationIlluminant::D65,
            xyz_to_camera: [
                [1.0 + matrix_offset, 0.0, 0.0],
                [0.0, 1.0, 0.0],
                [0.0, 0.0, 1.0],
            ],
            forward_camera_to_xyz_d50: None,
            hue_sat_map: None,
        }],
        look_table: None,
        tone_curve: None,
    }
}
