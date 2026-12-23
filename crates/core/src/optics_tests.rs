use rohditor_edit::{LensProfileSelection, OpticsAdjustments};
use rohditor_image::Orientation;
use rohditor_raw::{
    CaptureMetadata, EmbeddedCorrectionSource, EmbeddedLensCorrection, ImageRect, LevelPattern,
    PhotometricInterpretation, RadialCurve, RadialFrame, RawFileInfo,
};

use super::*;

fn info(frame: RadialFrame) -> RawFileInfo {
    RawFileInfo {
        format: "DNG".to_owned(),
        make: "Make".to_owned(),
        model: "Model".to_owned(),
        clean_make: "Make".to_owned(),
        clean_model: "Model".to_owned(),
        source_size_bytes: 0,
        source_identity: None,
        width: 120,
        height: 90,
        components_per_pixel: 1,
        source_bits_per_sample: None,
        decoded_bits_per_sample: 16,
        compression: None,
        active_area: Some(ImageRect {
            x: 10,
            y: 10,
            width: 100,
            height: 80,
        }),
        crop_area: Some(ImageRect {
            x: 20,
            y: 10,
            width: 80,
            height: 60,
        }),
        photometric_interpretation: PhotometricInterpretation::LinearRaw,
        black_levels: LevelPattern {
            values: vec![0.0],
            repeat_width: 1,
            repeat_height: 1,
            components_per_pixel: 1,
        },
        white_levels: vec![65535.0],
        as_shot_white_balance: [None; 4],
        xyz_to_camera: [[0.0; 3]; 4],
        color_matrices: Vec::new(),
        orientation: Orientation::Normal,
        capture: CaptureMetadata::default(),
        embedded_preview: None,
        embedded_lens_correction: Some(EmbeddedLensCorrection {
            source: EmbeddedCorrectionSource::Dng,
            frame,
            distortion: Some(RadialCurve {
                knots: vec![[0.0, 1.0], [1.0, 1.01]],
            }),
            chromatic_aberration: None,
            vignetting: None,
        }),
        baseline_exposure: None,
    }
}

#[test]
fn a_dng_centre_is_moved_into_the_recommended_crop() {
    let info = info(RadialFrame::ActiveArea {
        center_x: 0.5,
        center_y: 0.25,
    });
    let profile = embedded_lens_profile(&info).expect("embedded profile");
    // The axis is at sensor (60, 30): 40 px into the 80 px wide crop that
    // starts at x = 20, and 20 px into the 60 px tall one at y = 10.
    assert_eq!(profile.center, [0.5, 20.0 / 60.0]);
    // The farthest active-area corner is (10|110, 90): hypot(50, 60), in
    // half-diagonals of the 80 × 60 crop.
    let expected = 50.0_f64.hypot(60.0) / 40.0_f64.hypot(30.0);
    assert!((profile.radius - expected).abs() < 1e-12);
    assert_eq!(profile.source, "DNG");
    assert!(profile.available().distortion);
    assert!(!profile.available().vignetting);
}

#[test]
fn sony_curves_are_centred_on_the_frame() {
    let profile = embedded_lens_profile(&info(RadialFrame::FrameCenter)).expect("profile");
    assert_eq!(profile.center, [0.5, 0.5]);
    assert_eq!(profile.radius, 1.0);
    let mut without = info(RadialFrame::FrameCenter);
    without.embedded_lens_correction = None;
    assert_eq!(embedded_lens_profile(&without), None);
}

#[test]
fn automatic_prefers_the_embedded_corrections_and_needs_no_database() {
    let info = info(RadialFrame::FrameCenter);
    let mut adjustments = OpticsAdjustments {
        profile: LensProfileSelection::Automatic,
        ..OpticsAdjustments::default()
    };
    for selection in [
        LensProfileSelection::Automatic,
        LensProfileSelection::Embedded,
    ] {
        adjustments.profile = selection;
        let execution = resolve_execution(None, &info, &adjustments, 80, 60)
            .expect("resolved without Lensfun")
            .expect("an execution");
        let provenance = execution.provenance();
        assert_eq!(provenance.profile.id, EMBEDDED_PROFILE_ID);
        assert!(matches_recipe(Some(provenance), &adjustments));
    }

    let mut without = info.clone();
    without.embedded_lens_correction = None;
    adjustments.profile = LensProfileSelection::Embedded;
    assert!(resolve_execution(None, &without, &adjustments, 80, 60).is_err());
    // Without embedded data, Automatic needs the Lensfun database.
    adjustments.profile = LensProfileSelection::Automatic;
    assert!(resolve_execution(None, &without, &adjustments, 80, 60).is_err());
}
