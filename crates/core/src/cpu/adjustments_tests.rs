//! Tests for the global per-pixel adjustment stage.

use rohditor_edit::{
    CameraTone, EditRecipe, HslAdjustments, LightToneLut, RenderingProfileSelection, ToneCurve,
    ToneCurveLut,
};
use rohditor_image::{LinearRgbImage, LinearRgbSpace, Orientation};

use super::adjustments::{
    HSL_CHANNEL_CENTERS, apply_adjustments, apply_base_rendering, apply_hsl_adjustments,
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
        assert!((*value - standard_base_rendering_lut().sample(0.18)).abs() < 2.0e-6);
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

    // Without a fitted look Matched uses the static fallback tone,
    // and differs from Standard.
    matched.rendering.camera_tone = None;
    assert_ne!(
        render(&matched).data(),
        render(&EditRecipe::default()).data()
    );
    let mut fallback = matched.clone();
    fallback.rendering.camera_tone = Some(CameraTone::static_fallback());
    assert_eq!(render(&matched).data(), render(&fallback).data());
}

#[test]
fn the_base_curve_keeps_grey_and_channel_order_and_adds_saturation_where_it_is_steep() {
    let lut = standard_base_rendering_lut();
    let render = |source: [f32; 3]| {
        let mut pixel = source;
        apply_base_rendering(&mut pixel, lut);
        pixel
    };

    // Grey takes the curve itself.
    assert_eq!(render([0.4; 3]), [lut.sample(0.4); 3]);

    // The largest and smallest channel take the curve; the middle one lands halfway between
    // its own curve value and the one that keeps the hue, whichever channel each one is.
    let orange = [0.17, 0.04, 0.01];
    let [red, green, blue] = render(orange);
    assert!((red - lut.sample(0.17)).abs() < 1.0e-6);
    assert!((blue - lut.sample(0.01)).abs() < 1.0e-6);
    let hue_kept = blue + (red - blue) * (0.04 - 0.01) / (0.17 - 0.01);
    let expected = 0.5 * (hue_kept + lut.sample(0.04));
    assert!((green - expected).abs() < 1.0e-6);
    assert!((hue_kept - lut.sample(0.04)).abs() > 1.0e-3);
    assert_eq!(render([0.01, 0.17, 0.04]), [blue, red, green]);

    // The midtones are steeper than a straight line, so the color gets more saturated;
    // the shoulder pulls highlights toward white.
    let saturation = |[high, _, low]: [f32; 3]| (high - low) / high;
    assert!(saturation(render(orange)) > saturation(orange));
    let bright = [4.0, 2.0, 1.0];
    assert!(saturation(render(bright)) < saturation(bright));
}

#[test]
fn the_base_curve_never_pushes_a_color_out_of_the_working_gamut() {
    // A vivid orange that Matched used to boost until its blue went negative, which gamut
    // compression then turned yellow.
    let tone = CameraTone {
        knots: vec![[0.0, 0.0], [0.2, 0.15], [0.4, 0.6], [1.0, 1.0]],
    };
    let lut = crate::BaseRenderingLut::from_camera_tone(&tone);
    let mut pixel = [0.12, 0.05, 0.004];
    apply_base_rendering(&mut pixel, &lut);
    assert!(pixel.iter().all(|value| *value >= 0.0), "{pixel:?}");

    // Values that are already outside stay finite, and invalid ones are left alone.
    let mut outside = [0.3, 0.1, -0.02];
    apply_base_rendering(&mut outside, &lut);
    assert!((outside[2] + 0.02).abs() < 1.0e-6);
    let mut invalid = [0.3, f32::NAN, 0.1];
    apply_base_rendering(&mut invalid, &lut);
    assert_eq!((invalid[0], invalid[2]), (0.3, 0.1));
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
fn hsl_mixer_barely_moves_almost_gray_pixels_and_fades_in_smoothly() {
    let almost_gray = [0.5005, 0.5, 0.4998];
    assert!(hsl_channel_weights_from_working(almost_gray).is_none());
    assert!(hsl_channel_weights_from_working([0.5005, 0.5, 0.5]).is_none());
    assert!(hsl_channel_weights_from_working([0.5, 0.505, 0.501]).is_none());

    for value in [-1.0_f32, 1.0] {
        for make_adjustments in [
            |v| {
                let mut a = HslAdjustments::default();
                a.channels[0].hue = v;
                a
            },
            |v| {
                let mut a = HslAdjustments::default();
                a.channels[0].saturation = v;
                a
            },
            |v| {
                let mut a = HslAdjustments::default();
                a.channels[0].luminance = v;
                a
            },
        ] {
            let adjustments = make_adjustments(value);
            let mut pixel = almost_gray;
            apply_hsl_adjustments(&mut pixel, &adjustments);
            let max_delta = pixel
                .into_iter()
                .zip(almost_gray)
                .map(|(after, before)| (after - before).abs())
                .fold(0.0_f32, f32::max);
            assert!(
                max_delta < 0.002,
                "almost gray pixel moved by {max_delta} for value {value}: {pixel:?}"
            );
        }
    }

    // Check that luminance -1 on Red grows monotonically without a jump as chroma increases.
    let mut adjustments = HslAdjustments::default();
    adjustments.channels[0].luminance = -1.0;
    let offsets = [0.0_f32, 0.0005, 0.005, 0.01, 0.025, 0.05, 0.1, 0.25, 0.5];
    let mut previous_delta = 0.0_f32;
    for offset in offsets {
        let source = [0.5 + offset, 0.5, 0.5];
        let mut pixel = source;
        apply_hsl_adjustments(&mut pixel, &adjustments);
        let delta = (source[1] - pixel[1]).abs();
        assert!(
            delta >= previous_delta,
            "change dropped at offset {offset}: {delta} < {previous_delta}"
        );
        previous_delta = delta;
    }
    assert!(
        previous_delta > 0.2,
        "strong red should still move strongly"
    );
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
fn a_faded_curve_maps_luminance_without_jumps_beyond_white() {
    let mut recipe = neutral_recipe();
    recipe.light.tone_curve = ToneCurve {
        points: vec![[0.05, 0.15], [0.5, 0.5], [1.0, 0.85]],
    };
    let lut = ToneCurveLut::new(&recipe.light.tone_curve);
    // An asymmetric color at rising brightness, from below black to far above white.
    let source: Vec<f32> = (-20..600)
        .map(|step| step as f32 / 200.0)
        .flat_map(|scale| [1.2 * scale, 0.9 * scale, 0.7 * scale])
        .collect();
    let pixels = source.len() / 3;
    let mut image = LinearRgbImage::new(
        pixels,
        1,
        source.len(),
        LinearRgbSpace::Rec2020D65,
        source.clone(),
    )
    .expect("valid image");
    apply_adjustments(&mut image, &recipe).expect("valid recipe");
    let mut previous = f32::MIN;
    for (pixel, before) in image.data().chunks(3).zip(source.chunks(3)) {
        let (output, input) = (luminance(pixel), luminance(before));
        assert!((output - lut.sample(input)).abs() < 2.0e-6, "at {input}");
        assert!(output >= previous - 1.0e-6, "darker at {input}");
        previous = output;
    }
}

#[test]
fn lifted_black_is_a_clean_gray_even_with_noise() {
    // A dark patch whose channels have independent noise around black, some of it negative.
    let noise = |index: usize| ((index * 7_919 + 13) % 101) as f32 / 101.0 - 0.5;
    let source: Vec<f32> = (0..300).map(|index| 0.004 * noise(index)).collect();
    let mut image = LinearRgbImage::new(100, 1, 300, LinearRgbSpace::Rec2020D65, source.clone())
        .expect("valid image");
    let mut recipe = neutral_recipe();
    recipe.light.tone_curve = ToneCurve::through(&[[0.0, 0.25]]);
    let lut = ToneCurveLut::new(&recipe.light.tone_curve);
    let black = lut.black();
    assert!(black > 0.05, "a strong lift: {black}");
    // How much steeper than the straight line the curve is at black.
    let slope = (lut.sample(0.002) - black) / 0.002;
    assert!(slope < 5.0, "{slope}");
    apply_adjustments(&mut image, &recipe).expect("valid recipe");

    let spread = |pixel: &[f32]| {
        let brightest = pixel.iter().copied().fold(f32::MIN, f32::max);
        brightest - pixel.iter().copied().fold(f32::MAX, f32::min)
    };
    for (pixel, before) in image.data().chunks(3).zip(source.chunks(3)) {
        assert!((luminance(pixel) - black).abs() < 0.01, "{pixel:?}");
        assert!(
            spread(pixel) <= spread(before) * slope,
            "{before:?} became {pixel:?}"
        );
    }

    let mut black_image =
        LinearRgbImage::new(1, 1, 3, LinearRgbSpace::Rec2020D65, vec![0.0; 3]).expect("valid");
    apply_adjustments(&mut black_image, &recipe).expect("valid recipe");
    assert_eq!(black_image.data(), [black; 3]);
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
