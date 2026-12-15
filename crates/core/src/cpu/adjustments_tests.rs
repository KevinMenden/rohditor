//! Tests for the global per-pixel adjustment stage.

use rohditor_color::linear_srgb_to_srgb;
use rohditor_edit::{
    CameraTone, EditRecipe, HslAdjustments, LightToneLut, RenderingProfileSelection, ToneCurve,
    ToneCurveLut,
};
use rohditor_image::{LinearRgbImage, LinearRgbSpace, Orientation};

use super::adjustments::{
    HSL_CHANNEL_CENTERS, apply_adjustments, apply_camera_chroma, apply_hsl_adjustments,
    apply_luminance_delta, hsl_channel_weights, hsl_channel_weights_from_working, hsl_to_rgb,
    rgb_to_hsl,
};
use super::common::luminance;
use super::display::render_display_srgb8;
use crate::{OutputPolicy, standard_base_rendering_lut};

fn neutral_recipe() -> EditRecipe {
    let mut recipe = EditRecipe::default();
    recipe.rendering.profile = RenderingProfileSelection::NEUTRAL;
    recipe
}

#[test]
fn exposure_neutral_is_identity_and_known_ev_is_power_of_two() {
    let source = vec![0.1, 0.2, 0.3, 0.5, 0.6, 0.7];
    let mut neutral = LinearRgbImage::new(2, 1, 6, LinearRgbSpace::Rec2020D65, source.clone())
        .expect("valid image");
    apply_adjustments(&mut neutral, &neutral_recipe()).expect("neutral adjustment");
    assert_eq!(neutral.data(), source);

    let mut raised = neutral;
    let mut recipe = neutral_recipe();
    recipe.light.exposure_ev = 2.0;
    apply_adjustments(&mut raised, &recipe).expect("exposure adjustment");
    for (actual, original) in raised.data().iter().zip(source) {
        assert_eq!(*actual, original * 4.0);
    }
}

#[test]
fn standard_differs_from_neutral_and_applies_exposure_first() {
    let source = vec![0.09; 3];
    let mut standard = LinearRgbImage::new(1, 1, 3, LinearRgbSpace::Rec2020D65, source.clone())
        .expect("valid image");
    let mut exposed = LinearRgbImage::new(1, 1, 3, LinearRgbSpace::Rec2020D65, source.clone())
        .expect("valid image");
    let mut neutral = LinearRgbImage::new(1, 1, 3, LinearRgbSpace::Rec2020D65, source.clone())
        .expect("valid image");

    apply_adjustments(&mut standard, &EditRecipe::default()).expect("Standard rendering");
    let mut exposed_recipe = EditRecipe::default();
    exposed_recipe.light.exposure_ev = 1.0;
    apply_adjustments(&mut exposed, &exposed_recipe).expect("exposed Standard rendering");
    apply_adjustments(&mut neutral, &neutral_recipe()).expect("Neutral rendering");

    assert_ne!(standard.data(), source);
    assert_eq!(neutral.data(), source);
    for value in exposed.data() {
        assert!((*value - crate::ROHDITOR_STANDARD_MIDDLE_GRAY).abs() < 2.0e-6);
    }
}

#[test]
fn matched_replaces_the_base_rendering_instead_of_stacking_on_standard() {
    let source = vec![0.09, 0.09, 0.09, 0.4, 0.2, 0.1];
    let render = |recipe: &EditRecipe| {
        let mut image = LinearRgbImage::new(2, 1, 6, LinearRgbSpace::Rec2020D65, source.clone())
            .expect("valid image");
        apply_adjustments(&mut image, recipe).expect("render");
        image
    };

    // An identity camera tone leaves the neutral values alone. If Standard
    // were still applied underneath, the luminance would be compressed
    // a second time and differ from the source.
    let mut matched = EditRecipe::default();
    matched.rendering.profile = RenderingProfileSelection::MATCHED;
    matched.rendering.camera_tone = Some(CameraTone {
        knots: vec![[0.0, 0.0], [0.5, 0.5], [1.0, 1.0]],
    });
    for (value, expected) in render(&matched).data().iter().zip(&source) {
        assert!(
            (value - expected).abs() < 1.0e-3,
            "identity tone changed {expected} to {value}"
        );
    }

    // Without a fitted look Matched uses the static fallback tone and
    // color as a pair, and differs from Standard.
    matched.rendering.camera_tone = None;
    matched.rendering.camera_chroma = None;
    assert_ne!(
        render(&matched).data(),
        render(&EditRecipe::default()).data()
    );
    let mut fallback_pair = matched.clone();
    fallback_pair.rendering.camera_tone = Some(CameraTone::static_fallback());
    fallback_pair.rendering.camera_chroma = Some(rohditor_edit::CameraChroma::STATIC_FALLBACK);
    assert_eq!(render(&matched).data(), render(&fallback_pair).data());
}

#[test]
fn camera_chroma_scales_color_by_brightness_without_moving_luminance_or_grey() {
    let mut recipe = EditRecipe::default();
    recipe.rendering.profile = RenderingProfileSelection::MATCHED;
    // Identity tone isolates the chroma stage; gains fall from 2.0 in the
    // shadows to 0.5 in the highlights.
    recipe.rendering.camera_tone = Some(CameraTone {
        knots: vec![[0.0, 0.0], [0.5, 0.5], [1.0, 1.0]],
    });
    recipe.rendering.camera_chroma = Some(rohditor_edit::CameraChroma {
        gains: [2.0, 1.8, 1.6, 1.4, 1.2, 1.0, 0.8, 0.6, 0.5],
    });
    let source = vec![0.30, 0.10, 0.05, 0.18, 0.18, 0.18, 0.55, 0.45, 0.40];
    let render = |recipe: &EditRecipe| {
        let mut image = LinearRgbImage::new(3, 1, 9, LinearRgbSpace::Rec2020D65, source.clone())
            .expect("valid image");
        apply_adjustments(&mut image, recipe).expect("render");
        image
    };
    let output = render(&recipe);
    let (colored, grey, bright) = (
        output.pixel(0, 0).expect("pixel"),
        output.pixel(1, 0).expect("pixel"),
        output.pixel(2, 0).expect("pixel"),
    );
    // Grey stays grey and keeps its (identity-toned) value.
    assert!(grey.iter().all(|value| (value - 0.18).abs() < 1.0e-3));
    // Luminance is preserved while the colorful pixel's channels spread out.
    let before = luminance(&source[0..3]);
    assert!((luminance(colored) - before).abs() < 1.0e-3);
    assert!(colored[0] - colored[2] > source[0] - source[2]);
    // The same relative color at higher brightness gets a smaller gain, so
    // it ends up with less relative chroma than the shadow pixel's gain.
    let relative =
        |pixel: &[f32], reference: &[f32]| (pixel[0] - pixel[2]) / (reference[0] - reference[2]);
    assert!(relative(colored, &source[0..3]) > 1.0);
    assert!(relative(bright, &source[6..9]) < 1.0);

    // Other profiles ignore a stored chroma curve.
    recipe.rendering.profile = RenderingProfileSelection::STANDARD;
    let mut plain = recipe.clone();
    plain.rendering.camera_chroma = None;
    assert_eq!(render(&recipe).data(), render(&plain).data());
}

#[test]
fn camera_chroma_gain_is_continuous_across_zero_luminance() {
    // A strong shadow gain, so a jump at zero luminance would be large. The fixture is the
    // out-of-gamut pixel from the Metal parity failure (#303): opposite-signed channels whose
    // Rec.2020 luminance is zero, so rounding decides which side of zero it lands on.
    let chroma = rohditor_edit::CameraChroma {
        gains: [1.7, 1.6, 1.5, 1.4, 1.3, 1.2, 1.1, 1.0, 1.0],
    };
    let base = [-0.678_f32, 0.2627, 0.0];
    // The Rec.2020 weights sum to one, so adding `offset` to every channel moves the
    // luminance by `offset`.
    let render = |offset: f32| {
        let mut pixel = base.map(|value| value + offset);
        apply_camera_chroma(&mut pixel, &chroma);
        pixel
    };
    let max_difference = |a: [f32; 3], b: [f32; 3]| {
        a.iter()
            .zip(b)
            .map(|(a, b)| (a - b).abs())
            .fold(0.0_f32, f32::max)
    };

    // A rounding-sized luminance (what an FMA leaves instead of zero) barely moves the
    // pixel, and it lands next to the result just below zero, where no gain applies.
    let below = render(-1.0e-8);
    let above = render(1.0e-8);
    assert!(
        max_difference(below, base.map(|value| value - 1.0e-8)) < 1.0e-6,
        "{below:?}"
    );
    assert!(
        max_difference(above, below) < 1.0e-4,
        "{below:?} vs {above:?}"
    );

    // Small luminance perturbations give small output changes all along the ramp.
    for step in 0..40 {
        let level = step as f32 * 5.0e-6;
        let difference = max_difference(render(level + 1.0e-8), render(level));
        assert!(difference < 1.0e-3, "jump of {difference} at {level}");
    }

    // Above the ramp the full fitted gain applies.
    let offset = 1.0e-3;
    let lifted = render(offset);
    let gain = chroma.evaluate(linear_srgb_to_srgb(offset));
    for (value, source) in lifted.iter().zip(base) {
        let expected = offset + gain * source;
        assert!((value - expected).abs() < 1.0e-5, "{lifted:?}");
    }
}

#[test]
fn standard_tonal_scaling_preserves_positive_rgb_chromaticity() {
    let source = [0.8, 0.4, 0.2];
    let mut image = LinearRgbImage::new(1, 1, 3, LinearRgbSpace::Rec2020D65, source.to_vec())
        .expect("valid image");
    apply_adjustments(&mut image, &EditRecipe::default()).expect("Standard rendering");
    let output = image.pixel(0, 0).expect("rendered pixel");
    assert!((output[0] / output[1] - source[0] / source[1]).abs() < 1.0e-6);
    assert!((output[1] / output[2] - source[1] / source[2]).abs() < 1.0e-6);
}

#[test]
fn neutral_plus_clip_preserves_the_pre_rendering_reference_and_light_follows_standard() {
    let source = vec![0.15, 0.3, 0.6, 2.0, 2.0, 2.0];
    let image = LinearRgbImage::new(2, 1, 6, LinearRgbSpace::Rec2020D65, source.clone())
        .expect("valid image");
    let direct = render_display_srgb8(&image, Orientation::Normal, OutputPolicy::ClipToSrgb)
        .expect("direct legacy output");
    let mut neutral = image.clone();
    apply_adjustments(&mut neutral, &neutral_recipe()).expect("Neutral rendering");
    let rendered = render_display_srgb8(&neutral, Orientation::Normal, OutputPolicy::ClipToSrgb)
        .expect("Neutral output");
    assert_eq!(rendered.data(), direct.data());

    let mut standard_then_light =
        LinearRgbImage::new(1, 1, 3, LinearRgbSpace::Rec2020D65, vec![2.0; 3])
            .expect("valid highlight");
    let mut recipe = EditRecipe::default();
    recipe.light.highlights = -0.5;
    let standard_value = standard_base_rendering_lut().sample(2.0);
    let expected = LightToneLut::new(&recipe.light).sample(standard_value);
    apply_adjustments(&mut standard_then_light, &recipe).expect("ordered rendering");
    assert!(
        (standard_then_light.data()[0] - expected).abs() < 2.0e-6,
        "Light controls must consume Standard's compressed result"
    );
}

#[test]
fn contrast_pivot_and_saturation_grayscale_are_stable() {
    const CONTRAST_PIVOT: f32 = 0.18;
    let mut image = LinearRgbImage::new(
        2,
        1,
        6,
        LinearRgbSpace::Rec2020D65,
        vec![CONTRAST_PIVOT; 3]
            .into_iter()
            .chain([0.4; 3])
            .collect(),
    )
    .expect("valid image");
    let mut recipe = neutral_recipe();
    recipe.light.contrast = 1.0;
    recipe.color.saturation = 2.0;
    apply_adjustments(&mut image, &recipe).expect("valid adjustments");
    for value in image.pixel(0, 0).expect("pivot pixel") {
        assert!((*value - CONTRAST_PIVOT).abs() < 1.0e-6);
    }
    let gray = image.pixel(1, 0).expect("second pixel");
    assert!((gray[0] - gray[1]).abs() < 1.0e-6);
    assert!((gray[1] - gray[2]).abs() < 1.0e-6);
}

#[test]
fn tonal_controls_target_shadow_and_highlight_ranges() {
    let source = vec![0.1, 0.1, 0.1, 0.9, 0.9, 0.9];
    let mut shadows = LinearRgbImage::new(2, 1, 6, LinearRgbSpace::Rec2020D65, source.clone())
        .expect("valid image");
    let mut shadows_recipe = neutral_recipe();
    shadows_recipe.light.shadows = 1.0;
    apply_adjustments(&mut shadows, &shadows_recipe).expect("shadow adjustment");
    assert!(shadows.pixel(0, 0).expect("shadow pixel")[0] > source[0]);
    assert!(shadows.pixel(1, 0).expect("highlight pixel")[0] < source[3] + 0.001);

    let mut highlights =
        LinearRgbImage::new(2, 1, 6, LinearRgbSpace::Rec2020D65, source).expect("valid image");
    let mut highlights_recipe = neutral_recipe();
    highlights_recipe.light.highlights = -1.0;
    apply_adjustments(&mut highlights, &highlights_recipe).expect("highlight adjustment");
    assert!(highlights.pixel(1, 0).expect("highlight pixel")[0] < 0.9);
    assert!(highlights.pixel(0, 0).expect("shadow pixel")[0] > 0.099);
}

#[test]
fn tone_curve_regions_adjust_luminance_without_changing_neutral_color() {
    let mut image = LinearRgbImage::new(
        2,
        1,
        6,
        LinearRgbSpace::Rec2020D65,
        vec![0.2, 0.2, 0.2, 0.8, 0.8, 0.8],
    )
    .expect("valid image");
    let mut recipe = neutral_recipe();
    recipe.light.tone_curve = ToneCurve::through(&[[0.4, 0.5], [0.9, 0.85]]);
    apply_adjustments(&mut image, &recipe).expect("tone curve adjustment");
    for pixel in image.data().as_chunks::<3>().0 {
        assert!((pixel[0] - pixel[1]).abs() < 1.0e-6);
        assert!((pixel[1] - pixel[2]).abs() < 1.0e-6);
    }
    assert!(image.pixel(0, 0).expect("dark pixel")[0] > 0.2);
    assert!(image.pixel(1, 0).expect("light pixel")[0] < 0.8);
}

#[test]
fn hsl_mixer_and_color_grading_change_only_the_requested_color_regions() {
    let mut image = LinearRgbImage::new(
        2,
        1,
        6,
        LinearRgbSpace::Rec2020D65,
        vec![0.9, 0.2, 0.2, 0.1, 0.1, 0.1],
    )
    .expect("valid image");
    let mut recipe = neutral_recipe();
    recipe.color.hsl.channels[0].hue = 0.5;
    recipe.color.grading.shadows[2] = 1.0;
    apply_adjustments(&mut image, &recipe).expect("color adjustment");
    let red = image.pixel(0, 0).expect("red pixel");
    let shadow = image.pixel(1, 0).expect("shadow pixel");
    assert!(red[1] > 0.2);
    assert!(shadow[2] > 0.1);
}

#[test]
fn hsl_keeps_scene_linear_hdr_and_negative_range() {
    let source = [-0.25, 1.5, 2.25];
    let mut image = LinearRgbImage::new(1, 1, 3, LinearRgbSpace::Rec2020D65, source.to_vec())
        .expect("valid HDR image");
    let mut recipe = neutral_recipe();
    recipe.color.hsl.channels[4].hue = 0.5;

    apply_adjustments(&mut image, &recipe).expect("valid HSL adjustment");
    let pixel = image.pixel(0, 0).expect("pixel remains present");
    assert!(pixel.iter().all(|value| value.is_finite()));
    assert!(pixel.iter().any(|value| *value > 1.0));
    assert!(pixel.iter().any(|value| *value < 0.0));
}

#[test]
fn hsl_channel_weights_match_centers_midpoints_and_wraparound() {
    for (index, center) in HSL_CHANNEL_CENTERS.into_iter().enumerate() {
        let weights = hsl_channel_weights(center);
        for (channel, weight) in weights.into_iter().enumerate() {
            let expected = if channel == index { 1.0 } else { 0.0 };
            assert!((weight - expected).abs() < 1.0e-6);
        }
    }

    for index in 0..HSL_CHANNEL_CENTERS.len() {
        let next = (index + 1) % HSL_CHANNEL_CENTERS.len();
        let start = HSL_CHANNEL_CENTERS[index];
        let end = if next == 0 {
            1.0
        } else {
            HSL_CHANNEL_CENTERS[next]
        };
        let weights = hsl_channel_weights((start + end) * 0.5);
        assert!((weights[index] - 0.5).abs() < 1.0e-6);
        assert!((weights[next] - 0.5).abs() < 1.0e-6);
        assert!((weights.into_iter().sum::<f32>() - 1.0).abs() < 1.0e-6);
    }
}

#[test]
fn equal_hsl_band_values_are_not_amplified_in_overlap_regions() {
    let source_hsl = [45.0 / 360.0, 0.5, 0.5];
    let source = hsl_to_rgb(source_hsl);
    let mut pixel = source;
    let mut adjustments = HslAdjustments::default();
    for channel in &mut adjustments.channels {
        channel.hue = 0.4;
    }

    apply_hsl_adjustments(&mut pixel, &adjustments);

    let adjusted = rgb_to_hsl(pixel);
    assert!((adjusted[0] - (source_hsl[0] + 0.05)).abs() < 1.0e-6);
}

#[test]
fn hsl_mixer_does_not_assign_a_hue_to_neutral_pixels() {
    let mut pixel = [0.4; 3];
    let mut adjustments = HslAdjustments::default();
    for channel in &mut adjustments.channels {
        channel.hue = 1.0;
        channel.saturation = 1.0;
        channel.luminance = 1.0;
    }

    apply_hsl_adjustments(&mut pixel, &adjustments);

    assert_eq!(pixel, [0.4; 3]);
    assert!(hsl_channel_weights_from_working([0.4; 3]).is_none());
}

#[test]
fn working_colors_map_to_the_expected_mixer_bands() {
    for (sample, expected) in [
        ([1.0, 0.0, 0.0], 0),
        ([0.0, 1.0, 0.0], 3),
        ([0.0, 0.0, 1.0], 5),
    ] {
        let weights = hsl_channel_weights_from_working(sample)
            .expect("a saturated display primary has a stable hue");
        let selected = weights
            .into_iter()
            .enumerate()
            .max_by(|(_, left), (_, right)| left.total_cmp(right))
            .map(|(index, _)| index);
        assert_eq!(selected, Some(expected));
    }
}

#[test]
fn every_adjustment_stage_keeps_asymmetric_working_values_finite() {
    let mut image = LinearRgbImage::new(
        2,
        2,
        6,
        LinearRgbSpace::Rec2020D65,
        vec![
            -0.35, 0.08, 1.75, 0.02, 0.65, 1.20, 0.9, -0.1, 0.4, 1.4, 0.3, -0.2,
        ],
    )
    .expect("valid asymmetric HDR image");
    let mut recipe = neutral_recipe();
    recipe.light.exposure_ev = 1.25;
    recipe.light.contrast = -0.4;
    recipe.light.highlights = -0.7;
    recipe.light.shadows = 0.65;
    recipe.light.whites = 0.55;
    recipe.light.blacks = -0.6;
    recipe.light.tone_curve = ToneCurve::through(&[[0.2, 0.3], [0.45, 0.38], [0.85, 0.8]]);
    recipe.color.saturation = 1.45;
    recipe.color.vibrance = -0.6;
    for (index, channel) in recipe.color.hsl.channels.iter_mut().enumerate() {
        channel.hue = if index % 2 == 0 { 0.4 } else { -0.35 };
        channel.saturation = if index % 3 == 0 { 0.3 } else { -0.2 };
        channel.luminance = if index % 2 == 0 { -0.25 } else { 0.2 };
    }
    recipe.color.grading.shadows = [0.8, -0.6, 0.4];
    recipe.color.grading.midtones = [-0.5, 0.7, -0.3];
    recipe.color.grading.highlights = [0.35, -0.45, 0.65];

    apply_adjustments(&mut image, &recipe).expect("all adjustment values are valid");
    assert!(
        image.data().iter().all(|value| value.is_finite()),
        "adjustments produced a non-finite sample"
    );
}

#[test]
fn tone_curve_moves_luminance_and_leaves_hdr_samples_alone() {
    let source = vec![0.05, 0.05, 0.05, 0.4, 0.2, 0.1, 1.6, 1.4, 1.2];
    let mut image = LinearRgbImage::new(3, 1, 9, LinearRgbSpace::Rec2020D65, source.clone())
        .expect("valid image");
    let mut recipe = neutral_recipe();
    recipe.light.tone_curve = ToneCurve::through(&[[0.25, 0.4], [0.6, 0.65]]);
    apply_adjustments(&mut image, &recipe).expect("valid recipe");
    let lut = ToneCurveLut::new(&recipe.light.tone_curve);
    for (pixel, before) in image.data().chunks(3).zip(source.chunks(3)) {
        let expected = lut.sample(luminance(before));
        assert!((luminance(pixel) - expected).abs() < 1.0e-5, "{pixel:?}");
    }
    assert!(luminance(&image.data()[..3]) > 0.05, "shadows are lifted");
    assert_eq!(&image.data()[6..], &source[6..], "above 1.0 is untouched");
}

#[test]
fn channel_curves_move_only_their_channel_and_follow_the_luminance_curve() {
    // Asymmetric channels, with an HDR sample that must stay untouched.
    let source = vec![0.05, 0.1, 0.2, 0.4, 0.2, 0.1, 1.6, 1.4, 1.2];
    let mut image = LinearRgbImage::new(3, 1, 9, LinearRgbSpace::Rec2020D65, source.clone())
        .expect("valid image");
    let mut recipe = neutral_recipe();
    recipe.light.channel_curves.blue = ToneCurve::through(&[[0.3, 0.45], [0.7, 0.72]]);
    apply_adjustments(&mut image, &recipe).expect("valid recipe");
    let lut = ToneCurveLut::new(&recipe.light.channel_curves.blue);
    for (pixel, before) in image.data().chunks(3).zip(source.chunks(3)) {
        assert_eq!(pixel[0], before[0], "red is untouched");
        assert_eq!(pixel[1], before[1], "green is untouched");
        assert!(
            (pixel[2] - lut.sample(before[2])).abs() < 1.0e-6,
            "{pixel:?}"
        );
    }
    assert!(image.data()[2] > source[2], "blue is lifted");
    assert_eq!(&image.data()[6..], &source[6..], "above 1.0 is untouched");

    // The channel curve acts on the result of the luminance curve.
    let mut both = LinearRgbImage::new(3, 1, 9, LinearRgbSpace::Rec2020D65, source.clone())
        .expect("valid image");
    recipe.light.tone_curve = ToneCurve::through(&[[0.25, 0.4], [0.6, 0.65]]);
    apply_adjustments(&mut both, &recipe).expect("valid recipe");
    let mut luminance_only =
        LinearRgbImage::new(3, 1, 9, LinearRgbSpace::Rec2020D65, source).expect("valid image");
    recipe.light.channel_curves = Default::default();
    apply_adjustments(&mut luminance_only, &recipe).expect("valid recipe");
    for (pixel, toned) in both.data().chunks(3).zip(luminance_only.data().chunks(3)) {
        assert!((pixel[0] - toned[0]).abs() < 1.0e-6);
        assert!(
            (pixel[2] - lut.sample(toned[2])).abs() < 1.0e-6,
            "{pixel:?}"
        );
    }
}

#[test]
fn light_lut_preserves_negative_working_values_without_sign_flip() {
    let source = vec![-0.4, -0.2, -0.1];
    let mut image = LinearRgbImage::new(1, 1, 3, LinearRgbSpace::Rec2020D65, source.clone())
        .expect("valid image");
    let mut recipe = neutral_recipe();
    recipe.light.shadows = 1.0;

    apply_adjustments(&mut image, &recipe).expect("valid tonal adjustment");
    let pixel = image.pixel(0, 0).expect("pixel remains present");
    assert!(pixel.iter().all(|value| value.is_finite()));
    assert_eq!(pixel, source);
}

#[test]
fn tonal_luminance_transition_is_continuous_near_black() {
    let mut below_transition = [0.15, 0.1, 0.05];
    let mut above_transition = below_transition;
    apply_luminance_delta(&mut below_transition, 0.12, 0.0099);
    apply_luminance_delta(&mut above_transition, 0.12, 0.0101);
    for (below, above) in below_transition.iter().zip(above_transition) {
        assert!((below - above).abs() < 0.01);
    }

    let mut negative_crossing = [0.15, 0.1, 0.05];
    let mut positive_crossing = negative_crossing;
    apply_luminance_delta(&mut negative_crossing, 0.12, -0.0001);
    apply_luminance_delta(&mut positive_crossing, 0.12, 0.0001);
    for (negative, positive) in negative_crossing.iter().zip(positive_crossing) {
        assert!((negative - positive).abs() < 0.001);
    }
}

#[test]
fn three_way_rgb_tint_preserves_neutral_luminance() {
    let mut image = LinearRgbImage::new(1, 1, 3, LinearRgbSpace::Rec2020D65, vec![0.4, 0.4, 0.4])
        .expect("valid image");
    let mut recipe = neutral_recipe();
    recipe.color.grading.shadows[0] = 1.0;

    apply_adjustments(&mut image, &recipe).expect("valid grading adjustment");
    let pixel = image.pixel(0, 0).expect("pixel remains present");
    assert!((luminance(pixel) - 0.4).abs() < 1.0e-6);
    assert!(pixel[0] > pixel[1]);
    assert!(pixel[1] > pixel[2] - 1.0e-6);
}
