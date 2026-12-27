//! Retouch spots on the resident sources against the CPU, which applies them to the Base: the
//! fit preview and Source 1:1, with optics, defringe and profile tables.

use rohditor_core::{CancellationToken, CpuPipeline, OutputPolicy, PreviewOptions};
use rohditor_edit::{CameraProfileSelection, EditRecipe, LensProfileSelection, WhiteBalance};
use rohditor_image::Orientation;
use rohditor_raw::RawFrame;

use super::tests::{embedded_correction, fringed_frame, processors, readback};
use super::*;
use crate::preview::test_support::{
    gpu_test_guard, profile_with_tables, retouch_spots, standard_dynamic_recipe,
};
use crate::test_support::tolerances::{
    DEFRINGE_WITH_OPTICS, DISPLAY, OPTICS, RETOUCHED_PREVIEW, Tolerance,
};
use crate::test_support::{Comparison, Measure, rgb_of_rgba};

struct Case {
    name: &'static str,
    frame: RawFrame,
    recipe: EditRecipe,
    /// Bound on the working base of the fit preview.
    tolerance: Tolerance,
}

/// The cases on a frame `width` pixels wide, much wider than high.
fn cases(width: usize) -> Vec<Case> {
    let mut frame = fringed_frame(width, 90);
    frame.info.orientation = Orientation::Rotate90;
    let mut lens_frame = frame.clone();
    lens_frame.info.embedded_lens_correction = Some(embedded_correction());

    let mut plain = standard_dynamic_recipe();
    plain.retouch.spots = retouch_spots();
    plain.color.white_balance = WhiteBalance::ManualMultipliers {
        red: 1.4,
        green: 1.0,
        blue: 1.2,
    };
    plain.light.exposure_ev = 0.3;
    let mut profile = plain.clone();
    profile.color.camera_profile = CameraProfileSelection::Matrix(profile_with_tables(true, 3));
    let mut optics = plain.clone();
    optics.optics.profile = LensProfileSelection::Embedded;
    let mut defringe = optics.clone();
    defringe.defringe.purple_amount = 1.0;
    defringe.defringe.purple_hue = [250.0, 330.0];
    let case = |name, frame: &RawFrame, recipe, tolerance| Case {
        name,
        frame: frame.clone(),
        recipe,
        tolerance,
    };
    vec![
        case("plain", &frame, plain, RETOUCHED_PREVIEW),
        case("profile tables", &frame, profile, RETOUCHED_PREVIEW),
        case("optics", &lens_frame, optics, OPTICS),
        case(
            "optics and defringe",
            &lens_frame,
            defringe,
            DEFRINGE_WITH_OPTICS,
        ),
    ]
}

/// `recipe` developed on the CPU up to the camera source, resident on the GPU.
fn resident(
    processor: &mut GpuSpatialProcessor,
    frame: &RawFrame,
    recipe: &EditRecipe,
    options: PreviewOptions,
) -> (
    GpuCapturedSource,
    rohditor_core::SpatialCompletionDescription,
) {
    let token = CancellationToken::new();
    let cpu = CpuPipeline::default();
    let source = cpu
        .prepare_camera_source(frame, recipe, options, &token)
        .expect("camera source");
    let description = cpu
        .describe_spatial_completion(&source, &token)
        .expect("spatial description");
    let (resident, _) = processor
        .upload_captured_source(&cpu, &source, &token)
        .expect("resident source");
    (resident, description)
}

#[test]
#[ignore = "requires a GPU adapter; retouched fit preview against the CPU base and display"]
fn a_retouched_fit_preview_matches_the_cpu() {
    let _guard = gpu_test_guard();
    let (mut processor, display) = processors();
    let token = CancellationToken::new();
    let cpu = CpuPipeline::default();
    for case in cases(530) {
        // Reduced, and at the size of the source.
        for long_edge in [240, 530] {
            let label = format!("{} at {long_edge}", case.name);
            let options = PreviewOptions {
                max_long_edge: long_edge,
                ..Default::default()
            };
            let (resident, description) =
                resident(&mut processor, &case.frame, &case.recipe, options);
            let (preview, mut metrics) = processor
                .reduce_preview(&resident, description, &token)
                .expect("GPU reduction");
            let preview = processor
                .retouch_preview(preview, &case.recipe, &mut metrics, &token)
                .expect("GPU retouch");
            assert!(metrics.retouch > Duration::ZERO);
            assert!(matches!(
                processor.read_reconstruction(&preview, Default::default(), &token),
                Err(crate::GpuPreviewError::BaseMismatch { .. })
            ));

            let base = cpu
                .prepare_preview_base(&case.frame, &case.recipe, options, &token)
                .expect("CPU base");
            let mut unretouched = case.recipe.clone();
            unretouched.retouch.spots.clear();
            let untouched = cpu
                .prepare_preview_base(&case.frame, &unretouched, options, &token)
                .expect("CPU base without spots");
            let change = Comparison::new(
                base.image().data(),
                untouched.image().data(),
                Measure::Absolute,
            );
            change.assert(
                format_args!("{label}: the spots must visibly act"),
                change.max() > 1e-2,
            );
            let actual = rgb_of_rgba(&readback(&processor, &preview));
            Comparison::new(&actual, base.image().data(), case.tolerance.measure)
                .located(base.image().width(), 3)
                .assert_within(&label, &case.tolerance);

            // The adopted source keeps serving edits after the Base, and nothing before it.
            let source = display
                .adopt_spatial_preview(preview, &case.recipe)
                .expect("retouched source");
            let mut edited = case.recipe.clone();
            edited.light.exposure_ev = -0.4;
            edited.color.saturation = 0.3;
            let gpu = display
                .render(&source, &edited, OutputPolicy::ClipToSrgb, None)
                .expect("GPU preview");
            let gpu = display.readback_display(&gpu).expect("display readback");
            let expected = cpu
                .render_preview(&case.frame, &edited, options)
                .expect("CPU preview");
            Comparison::display(&gpu, expected.image.data())
                .assert_within(format!("{label}, edited"), &DISPLAY);
            for change in [
                |recipe: &mut EditRecipe| recipe.retouch.spots.clear(),
                |recipe: &mut EditRecipe| recipe.retouch.spots[0].source_offset.y = -0.1,
                |recipe: &mut EditRecipe| recipe.color.white_balance = WhiteBalance::AsShot,
                |recipe: &mut EditRecipe| {
                    recipe.color.camera_profile =
                        CameraProfileSelection::Matrix(profile_with_tables(false, 1));
                },
            ] {
                let mut other = case.recipe.clone();
                change(&mut other);
                assert!(!source.matches_recipe(&other), "{label}");
                assert!(!source.supports_white_balance_draft(&other), "{label}");
            }
        }
    }
}

#[test]
#[ignore = "requires a GPU adapter; retouched Source 1:1 against the CPU display"]
fn a_retouched_source_one_to_one_matches_the_cpu() {
    let _guard = gpu_test_guard();
    let (mut processor, display) = processors();
    // Several texture tiles, so that windows and conversion regions cross their seams.
    processor.force_maximum_tile_edge(300);
    let token = CancellationToken::new();
    // Wide enough for two conversion regions.
    for case in cases(1060) {
        let options = PreviewOptions {
            max_long_edge: 1060,
            ..Default::default()
        };
        // With the camera-native planes still held elsewhere, and with them given up.
        for shared in [true, false] {
            let label = format!("{} shared={shared}", case.name);
            let (resident, description) =
                resident(&mut processor, &case.frame, &case.recipe, options);
            assert!(resident.planes.layout.layers > 1);
            let camera_planes = resident.planes.storage_views()[0].clone();
            let full = processor
                .full_resolution_source(&resident, description, &token)
                .expect("full source");
            let kept = shared.then_some(resident);
            let mut metrics = SpatialMetrics::default();
            let full = processor
                .retouch_full(full, &case.recipe, &mut metrics, &token)
                .expect("GPU retouch");
            assert_eq!(
                full.planes.storage_views()[0] == &camera_planes,
                !shared && full.description.optics().provenance().is_none(),
                "{label}: planes reused only when nothing else reads them"
            );
            assert!(full.matches_recipe(&case.recipe), "{label}");
            drop(kept);

            let mut edited = case.recipe.clone();
            edited.light.exposure_ev = -0.4;
            let frame = display
                .render_spatial_full(&full, &edited, OutputPolicy::ClipToSrgb, None)
                .expect("GPU Source 1:1");
            let actual = display.readback_display(&frame).expect("display readback");
            let expected = CpuPipeline::default()
                .render_source_scale_preview(&case.frame, &edited, options.render, &token)
                .expect("CPU Source 1:1");
            Comparison::display(&actual, expected.image.data()).assert_within(&label, &DISPLAY);

            edited.retouch.spots.pop();
            assert!(matches!(
                display.render_spatial_full(&full, &edited, OutputPolicy::ClipToSrgb, None),
                Err(GpuPreviewError::BaseMismatch { .. })
            ));
        }
    }
}

#[test]
#[ignore = "requires a GPU adapter; a retouch that does not fit is a routing answer"]
fn a_retouch_over_the_budget_is_left_to_the_cpu_and_the_next_one_works() {
    let _guard = gpu_test_guard();
    let (mut processor, _) = processors();
    let token = CancellationToken::new();
    let case = cases(530).remove(0);
    let options = PreviewOptions {
        max_long_edge: 530,
        ..Default::default()
    };
    let (resident, description) = resident(&mut processor, &case.frame, &case.recipe, options);
    let full = processor
        .full_resolution_source(&resident, description, &token)
        .expect("full source");
    processor.set_budget(1024);
    let mut metrics = SpatialMetrics::default();
    let error = processor
        .retouch_full(full.clone(), &case.recipe, &mut metrics, &token)
        .expect_err("no room for a second set of planes");
    assert!(error.is_routing(), "{error}");
    processor.set_budget(crate::memory::POOL_BYTES);
    let cancelled = CancellationToken::new();
    cancelled.cancel();
    assert!(matches!(
        processor.retouch_full(full.clone(), &case.recipe, &mut metrics, &cancelled),
        Err(GpuPreviewError::Cancelled)
    ));
    processor
        .retouch_full(full, &case.recipe, &mut metrics, &token)
        .expect("the processor is still usable");
}
