use rohditor_image::{LinearRgbImage, LinearRgbSpace};

use super::*;
use crate::radial::RadialMultipliers;

const ALL: CorrectionComponents = CorrectionComponents {
    distortion: true,
    vignetting: true,
    chromatic_aberration: true,
};

fn constant(value: f32) -> RadialKnots {
    vec![[0.0, value], [1.0, value]]
}

fn profile() -> EmbeddedProfile {
    EmbeddedProfile {
        source: "Test".to_owned(),
        camera: "Camera".to_owned(),
        center: [0.5, 0.5],
        radius: 1.0,
        distortion: None,
        chromatic_aberration: None,
        vignetting: None,
    }
}

/// A smooth pincushion-like curve with Sony's knot spacing.
fn sony_like() -> RadialKnots {
    (0..16)
        .map(|index| {
            let radius = (index as f32 + 0.5) / 15.0;
            [radius, 1.0 + 0.03 * radius * radius]
        })
        .collect()
}

fn image(width: usize, height: usize) -> LinearRgbImage<f32> {
    let pixels = (0..width * height * 3)
        .map(|index| 0.1 + (index % 97) as f32 / 200.0)
        .collect();
    LinearRgbImage::new(
        width,
        height,
        width * 3,
        LinearRgbSpace::CameraNative,
        pixels,
    )
    .expect("valid image")
}

#[test]
fn curves_interpolate_linearly_and_hold_outside_their_knots() {
    let knots = vec![[0.25, 2.0], [0.75, 4.0]];
    assert_eq!(evaluate(&knots, 0.0), 2.0);
    assert_eq!(evaluate(&knots, 0.5), 3.0);
    assert_eq!(evaluate(&knots, 0.625), 3.5);
    assert_eq!(evaluate(&knots, 1.0), 4.0);
    assert_eq!(evaluate(&[], 0.5), 1.0);
}

#[test]
fn the_table_samples_each_curve_and_leaves_the_rest_at_one() {
    let red_blue = [constant(1.01), constant(0.99)];
    let table = RadialTable::new(Some(&sony_like()), Some(&red_blue), None);
    let knots = table.knots();
    assert_eq!(
        knots[0],
        [1.0 + 0.03 * (0.5_f32 / 15.0).powi(2), 1.01, 0.99, 1.0]
    );
    assert!((knots[RADIAL_TABLE_KNOTS - 1][0] - 1.03).abs() < 1e-3);
    // Halfway between two knots is their mean; past radius 1 the last knot.
    let between = table.sample(1.5 / (RADIAL_TABLE_KNOTS - 1) as f32);
    assert!((between[0] - (knots[1][0] + knots[2][0]) / 2.0).abs() < 1e-7);
    assert_eq!(table.sample(1.4), knots[RADIAL_TABLE_KNOTS - 1]);
}

#[test]
fn identity_curves_only_zoom_by_the_automatic_scale() {
    let profile = EmbeddedProfile {
        distortion: Some(constant(1.0)),
        chromatic_aberration: Some([constant(1.0), constant(1.0)]),
        vignetting: Some(constant(1.0)),
        ..profile()
    };
    let execution = profile.plan(ALL, 9, 6).expect("plan").execution();
    assert_eq!(execution.components(), ALL);
    // The cubic footprint keeps every source one pixel inside the frame.
    let scale = execution.scale();
    let (center_x, center_y) = (4.0, 2.5);
    for (x, y) in [(0, 0), (8, 0), (3, 2), (8, 5)] {
        let expected_x = center_x + (x as f32 - center_x) / scale;
        let expected_y = center_y + (y as f32 - center_y) / scale;
        for (source_x, source_y) in execution.map_coordinates(x, y).expect("mapped") {
            assert!(
                (source_x - expected_x).abs() < 1e-4,
                "{x},{y} -> {source_x}"
            );
            assert!(
                (source_y - expected_y).abs() < 1e-4,
                "{x},{y} -> {source_y}"
            );
        }
    }
}

#[test]
fn distortion_scales_around_an_off_centre_axis_and_stays_inside_the_frame() {
    let (width, height) = (40, 30);
    let profile = EmbeddedProfile {
        center: [0.4, 0.5],
        radius: 1.2,
        distortion: Some(constant(1.05)),
        chromatic_aberration: Some([constant(1.01), constant(0.98)]),
        ..profile()
    };
    let execution = profile.plan(ALL, width, height).expect("plan").execution();
    // A pincushion multiplier above 1 needs zooming in to keep sources inside.
    let scale = execution.scale();
    assert!(scale > 1.0, "scale {scale}");
    let center_x = 0.4 * width as f32 - 0.5;
    let center_y = 0.5 * height as f32 - 0.5;
    let (x, y) = (31, 4);
    let [red, green, blue] = execution.map_coordinates(x, y).expect("mapped");
    for (source, multiplier) in [(red, 1.05 * 1.01), (green, 1.05), (blue, 1.05 * 0.98)] {
        let expected_x = center_x + (x as f32 - center_x) / scale * multiplier;
        let expected_y = center_y + (y as f32 - center_y) / scale * multiplier;
        assert!(
            (source.0 - expected_x).abs() < 1e-3,
            "{source:?} vs {expected_x}"
        );
        assert!(
            (source.1 - expected_y).abs() < 1e-3,
            "{source:?} vs {expected_y}"
        );
    }
    // The corners still sample inside the frame.
    for (x, y) in [
        (0, 0),
        (width - 1, 0),
        (0, height - 1),
        (width - 1, height - 1),
    ] {
        for (source_x, source_y) in execution.map_coordinates(x, y).expect("mapped") {
            assert!(source_x >= 1.0 && source_x <= (width - 2) as f32);
            assert!(source_y >= 1.0 && source_y <= (height - 2) as f32);
        }
    }
}

#[test]
fn only_requested_and_available_corrections_are_applied() {
    let profile = EmbeddedProfile {
        distortion: Some(sony_like()),
        vignetting: Some(constant(1.5)),
        ..profile()
    };
    assert_eq!(
        profile.summary().available,
        CorrectionComponents {
            distortion: true,
            vignetting: true,
            chromatic_aberration: false,
        }
    );
    let vignetting_only = CorrectionComponents {
        vignetting: true,
        ..CorrectionComponents::none()
    };
    let plan = profile.plan(vignetting_only, 16, 12).expect("plan");
    let execution = plan.execution();
    assert_eq!(execution.distortion(), None);
    assert_eq!(execution.tca(), None);
    assert_eq!(execution.vignetting(), Some(VignettingModel::Embedded));
    assert_eq!(execution.scale(), 1.0);
    assert_eq!(execution.provenance().profile.id, EMBEDDED_PROFILE_ID);

    let all = profile.plan(ALL, 16, 12).expect("plan").execution();
    assert!(!all.components().chromatic_aberration);
    assert_ne!(
        all.provenance().content_fingerprint,
        execution.provenance().content_fingerprint
    );
    let nothing = profile
        .plan(CorrectionComponents::none(), 16, 12)
        .expect("plan");
    assert!(nothing.execution().radial_table().is_none());
}

#[test]
fn vignetting_multiplies_each_pixel_by_the_gain_at_its_radius() {
    let (width, height) = (7, 5);
    let profile = EmbeddedProfile {
        // Gain 1 at the centre rising to 3 at radius 1 (the half-diagonal).
        vignetting: Some(vec![[0.0, 1.0], [1.0, 3.0]]),
        ..profile()
    };
    let vignetting = CorrectionComponents {
        vignetting: true,
        ..CorrectionComponents::none()
    };
    let input = image(width, height);
    let result = profile
        .plan(vignetting, width, height)
        .expect("plan")
        .apply(input.clone())
        .expect("applied");
    let half_diagonal = (width as f32 / 2.0).hypot(height as f32 / 2.0);
    for (x, y) in [(3, 2), (0, 0), (6, 1), (2, 4)] {
        let radius = (x as f32 - 3.0).hypot(y as f32 - 2.0) / half_diagonal;
        let gain = 1.0 + 2.0 * radius;
        for channel in 0..3 {
            let index = (y * width + x) * 3 + channel;
            let expected = input.data()[index] * gain;
            assert!(
                (result.image.data()[index] - expected).abs() < 1e-5,
                "({x},{y}) channel {channel}"
            );
        }
    }
}

#[test]
fn the_cpu_radial_lut_accepts_embedded_curves() {
    let profile = EmbeddedProfile {
        distortion: Some(sony_like()),
        chromatic_aberration: Some([constant(1.0005), constant(0.9995)]),
        ..profile()
    };
    let execution = profile.plan(ALL, 600, 400).expect("plan").execution();
    let table = RadialMultipliers::build(&execution).expect("radial work");
    assert_eq!(table.guard, None);
    let applied = execution
        .apply_cancellable(image(600, 400), &crate::correction::NeverCancelled)
        .expect("applied");
    assert!(applied.image.data().iter().all(|value| value.is_finite()));
}

/// Every pixel centre of a frame shrunk threefold is the centre of a pixel of the full one, so
/// the two can be compared exactly.
#[test]
fn a_reduced_correction_reads_the_same_points_of_the_photo() {
    let profile = EmbeddedProfile {
        center: [0.4, 0.55],
        radius: 1.2,
        distortion: Some(sony_like()),
        chromatic_aberration: Some([constant(1.01), constant(0.98)]),
        ..profile()
    };
    let full = profile.plan(ALL, 120, 90).expect("plan").execution();
    let reduced = full.reduced(40, 30).expect("reduced");
    assert_eq!(reduced.dimensions(), (40, 30));
    assert_eq!(reduced.scale(), full.scale());
    for (x, y) in [(0, 0), (39, 0), (11, 7), (3, 29), (39, 29)] {
        let small = reduced.map_coordinates(x, y).expect("mapped");
        let large = full.map_coordinates(3 * x + 1, 3 * y + 1).expect("mapped");
        for ((small_x, small_y), (large_x, large_y)) in small.into_iter().zip(large) {
            assert!((3.0 * small_x + 1.0 - large_x).abs() < 1e-3, "{x},{y}");
            assert!((3.0 * small_y + 1.0 - large_y).abs() < 1e-3, "{x},{y}");
        }
    }
}

#[test]
fn a_reduced_correction_continues_the_border_pixels() {
    // The full frame keeps a margin of one of its own pixels, far less than a pixel here.
    let profile = EmbeddedProfile {
        distortion: Some(constant(1.0)),
        ..profile()
    };
    let full = profile.plan(ALL, 900, 600).expect("plan").execution();
    let reduced = full.reduced(9, 6).expect("reduced");
    let flat = LinearRgbImage::new(
        9,
        6,
        27,
        LinearRgbSpace::CameraNative,
        [0.2, 0.4, 0.8].repeat(54),
    )
    .expect("image");
    let corrected = reduced
        .apply_cancellable(flat, &crate::correction::NeverCancelled)
        .expect("corrected")
        .image;
    for pixel in corrected.data().as_chunks::<3>().0 {
        for (actual, expected) in pixel.iter().zip([0.2, 0.4, 0.8]) {
            assert!((actual - expected).abs() < 1e-5);
        }
    }
}
