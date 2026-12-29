use std::collections::BTreeMap;

use super::*;
use crate::test_support::{changed_paths, fully_edited, leaves};
use crate::{EditRecipe, HighlightMethod, RenderingProfileSelection, ToneCurve, WhiteBalance};

#[test]
fn every_recipe_field_belongs_to_exactly_one_section() {
    let defaults = EditRecipe::default();
    let edited = fully_edited();
    let everything = changed_paths(&defaults, &edited);

    // The fixture must touch every field, or a new field could slip through
    // unnoticed. Add new fields to `fully_edited`, then to a section.
    // (Some values cannot differ in a valid recipe: the schema version, the
    // current process version and the first point of the tone curve.)
    let fixed = [
        "recipe.schema_version",
        "recipe.rendering.profile.process_version",
        "recipe.light.tone_curve.points[0][0]",
        "recipe.light.tone_curve.points[0][1]",
        "recipe.light.channel_curves.red.points[0][0]",
        "recipe.light.channel_curves.red.points[0][1]",
        "recipe.light.channel_curves.green.points[0][0]",
        "recipe.light.channel_curves.green.points[0][1]",
        "recipe.light.channel_curves.blue.points[0][0]",
        "recipe.light.channel_curves.blue.points[0][1]",
    ];
    for path in leaves(&defaults).keys() {
        assert!(
            fixed.contains(&path.as_str()) || everything.contains(path),
            "fully_edited() leaves {path} at its default"
        );
    }

    let mut owners: BTreeMap<String, RecipeSection> = BTreeMap::new();
    for section in RecipeSection::ALL {
        let paths = changed_paths(&defaults, &copy_sections(&defaults, &edited, &[section]));
        assert!(!paths.is_empty(), "{section:?} owns no field");
        for path in paths {
            if let Some(other) = owners.insert(path.clone(), section) {
                panic!("{path} is owned by both {other:?} and {section:?}");
            }
        }
    }
    let unowned: Vec<_> = everything
        .iter()
        .filter(|path| !owners.contains_key(*path))
        .collect();
    assert!(unowned.is_empty(), "fields in no section: {unowned:?}");
}

#[test]
fn only_per_photo_sections_are_photo_specific() {
    let photo_specific: Vec<_> = RecipeSection::ALL
        .into_iter()
        .filter(|section| section.is_photo_specific())
        .collect();
    assert_eq!(
        photo_specific,
        [
            RecipeSection::WhiteBalance,
            RecipeSection::ColorProfile,
            RecipeSection::CameraLook,
            RecipeSection::Retouch,
            RecipeSection::Optics,
            RecipeSection::Geometry,
            RecipeSection::LocalMasks,
        ]
    );
}

#[test]
fn copying_a_section_leaves_the_others_alone() {
    let mut recipe = EditRecipe::default();
    recipe.light.exposure_ev = 0.7;
    recipe.light.tone_curve = ToneCurve::through(&[[0.3, 0.4]]);
    recipe.color.saturation = 1.4;
    recipe.color.hsl.channels[2].hue = 0.3;
    let defaults = EditRecipe::default();

    let tone = copy_sections(&recipe, &defaults, &[RecipeSection::Tone]);
    assert_eq!(tone.light.exposure_ev, 0.0);
    assert_eq!(tone.light.tone_curve, recipe.light.tone_curve);
    assert_eq!(tone.color.saturation, 1.4);

    let curve = copy_sections(&recipe, &defaults, &[RecipeSection::ToneCurve]);
    assert_eq!(curve.light.tone_curve, defaults.light.tone_curve);
    assert_eq!(curve.light.exposure_ev, 0.7);

    let saturation = copy_sections(&recipe, &defaults, &[RecipeSection::Saturation]);
    assert_eq!(saturation.color.saturation, defaults.color.saturation);
    assert_eq!(saturation.color.hsl, recipe.color.hsl);
}

#[test]
fn copying_takes_the_sources_values_not_neutral_ones() {
    let recipe = fully_edited();
    let mut source = EditRecipe::default();
    source.color.saturation = 1.1;

    let copied = copy_sections(&recipe, &source, &[RecipeSection::Saturation]);
    assert_eq!(copied.color.saturation, 1.1);
    assert_eq!(copied.color.vibrance, source.color.vibrance);
    assert_eq!(copied.color.hsl, recipe.color.hsl);
}

#[test]
fn copying_all_sections_gives_the_source_but_keeps_the_schema_version() {
    let defaults = EditRecipe::default();
    let mut base = fully_edited();
    base.schema_version += 1;

    let copied = copy_sections(&base, &defaults, &RecipeSection::ALL);
    assert_eq!(
        copied,
        EditRecipe {
            schema_version: base.schema_version,
            ..defaults
        }
    );
}

#[test]
fn color_profile_choice_and_fitted_look_are_separate_sections() {
    let mut recipe = fully_edited();
    recipe.rendering.profile = RenderingProfileSelection::default();
    let mut source = EditRecipe::default();
    source.rendering.profile = RenderingProfileSelection::MATCHED;

    // Resetting the profile choice keeps the fitted look of the photo ...
    let profile = copy_sections(&recipe, &source, &[RecipeSection::ColorProfile]);
    assert_eq!(
        profile.rendering.profile,
        RenderingProfileSelection::MATCHED
    );
    assert_eq!(profile.rendering.camera_tone, recipe.rendering.camera_tone);
    assert_eq!(profile.color.camera_profile, source.color.camera_profile);

    // ... and the look only moves when asked for.
    let look = copy_sections(&recipe, &source, &[RecipeSection::CameraLook]);
    assert_eq!(look.rendering.camera_tone, None);
    assert_eq!(look.rendering.profile, recipe.rendering.profile);
}

#[test]
fn listing_a_section_twice_does_not_blend_it_twice() {
    let base = EditRecipe::default();
    let preset = fully_edited();
    let once = blend_sections(&base, &preset, &[RecipeSection::Tone], 0.25);
    let twice = blend_sections(
        &base,
        &preset,
        &[RecipeSection::Tone, RecipeSection::Tone],
        0.25,
    );
    assert_eq!(once, twice);
}

#[test]
fn blend_ends_are_exactly_the_base_and_the_preset() {
    let base = fully_edited();
    let mut preset = EditRecipe::default();
    preset.light.exposure_ev = 0.123_456_79;
    preset.light.shadows = -0.37;

    let none = blend_sections(&base, &preset, &RecipeSection::ALL, 0.0);
    assert_eq!(none, base);

    let full = blend_sections(&base, &preset, &RecipeSection::ALL, 1.0);
    assert_eq!(full, preset);
    assert_eq!(full.light.exposure_ev, 0.123_456_79);

    // Out-of-range amounts are clamped; NaN blends nothing.
    assert_eq!(
        blend_sections(&base, &preset, &RecipeSection::ALL, 3.0),
        full
    );
    assert_eq!(
        blend_sections(&base, &preset, &RecipeSection::ALL, -1.0),
        none
    );
    assert_eq!(
        blend_sections(&base, &preset, &RecipeSection::ALL, f32::NAN),
        none
    );
}

#[test]
fn blend_interpolates_numbers_in_the_chosen_sections_only() {
    let base = EditRecipe::default();
    let mut preset = EditRecipe::default();
    preset.light.exposure_ev = 1.0;
    preset.light.shadows = -0.8;
    preset.light.tone_curve = ToneCurve::through(&[[0.6, 0.8]]);
    preset.color.hsl.channels[2].hue = 0.6;
    preset.color.grading.midtones = [0.2, 0.0, -0.4];
    preset.defringe.purple_hue = [260.0, 300.0];

    let blended = blend_sections(
        &base,
        &preset,
        &[
            RecipeSection::Tone,
            RecipeSection::ColorMixer,
            RecipeSection::ColorGrading,
            RecipeSection::Defringe,
        ],
        0.25,
    );
    assert!((blended.light.exposure_ev - 0.25).abs() < 1.0e-6);
    assert!((blended.light.shadows + 0.2).abs() < 1.0e-6);
    assert!((blended.color.hsl.channels[2].hue - 0.15).abs() < 1.0e-6);
    assert_eq!(blended.color.hsl.channels[1], base.color.hsl.channels[1]);
    assert!((blended.color.grading.midtones[0] - 0.05).abs() < 1.0e-6);
    assert!((blended.color.grading.midtones[2] + 0.1).abs() < 1.0e-6);
    let hue = base.defringe.purple_hue;
    let expected = [
        hue[0] + (260.0 - hue[0]) * 0.25,
        hue[1] + (300.0 - hue[1]) * 0.25,
    ];
    assert!(
        blended
            .defringe
            .purple_hue
            .iter()
            .zip(expected)
            .all(|(got, want)| (got - want).abs() < 1.0e-4)
    );
    // Not listed: untouched even though the preset differs.
    assert_eq!(blended.light.tone_curve, base.light.tone_curve);
}

#[test]
fn blending_black_and_white_switches_at_half_and_moves_the_amounts() {
    let base = EditRecipe::default();
    let mut preset = EditRecipe::default();
    preset.color.black_and_white.enabled = true;
    preset.color.black_and_white.mixer[5] = -0.8;
    preset.color.saturation = 1.4;
    let blend = |amount| {
        let blended = blend_sections(&base, &preset, &[RecipeSection::BlackAndWhite], amount);
        assert_eq!(blended.color.saturation, base.color.saturation);
        blended.color.black_and_white
    };
    assert!(!blend(0.25).enabled);
    assert!((blend(0.25).mixer[5] + 0.2).abs() < 1.0e-6);
    assert!(blend(0.5).enabled);
    assert!((blend(0.5).mixer[5] + 0.4).abs() < 1.0e-6);
    assert_eq!(blend(1.0), preset.color.black_and_white);
}

#[test]
fn two_bent_curves_blend_only_when_their_inputs_match() {
    let mut base = EditRecipe::default();
    base.light.tone_curve = ToneCurve::through(&[[0.25, 0.25], [0.75, 0.75]]);
    let mut preset = EditRecipe::default();
    preset.light.tone_curve = ToneCurve::through(&[[0.25, 0.15], [0.75, 0.95]]);
    let section = [RecipeSection::ToneCurve];

    let blended = blend_sections(&base, &preset, &section, 0.5)
        .light
        .tone_curve;
    blended
        .validate()
        .expect("a blend of valid curves is valid");
    assert_eq!(blended.points[1], [0.25, 0.2]);
    assert_eq!(blended.points[2], [0.75, 0.85]);

    base.light.tone_curve = ToneCurve::through(&[[0.25, 0.3], [0.75, 0.75]]);
    preset.light.tone_curve = ToneCurve::through(&[[0.4, 0.6]]);
    let below = blend_sections(&base, &preset, &section, 0.4)
        .light
        .tone_curve;
    let above = blend_sections(&base, &preset, &section, 0.6)
        .light
        .tone_curve;
    assert_eq!(below, base.light.tone_curve);
    assert_eq!(above, preset.light.tone_curve);
}

/// The tone curve of `preset` over that of `base` at `amount`.
fn blended_curve(base: &ToneCurve, preset: &ToneCurve, amount: f32) -> ToneCurve {
    let recipe = |curve: &ToneCurve| {
        let mut recipe = EditRecipe::default();
        recipe.light.tone_curve = curve.clone();
        recipe
    };
    let section = [RecipeSection::ToneCurve];
    let blended = blend_sections(&recipe(base), &recipe(preset), &section, amount);
    blended.validate().expect("a blend of valid curves");
    blended.light.tone_curve
}

#[test]
fn a_curve_blends_with_the_straight_line_at_every_amount() {
    let straight = ToneCurve::default();
    let curve = ToneCurve::through(&[[0.0, 0.1], [0.3, 0.2], [0.7, 0.8], [1.0, 0.9]]);
    let weak = blended_curve(&straight, &curve, 0.4);
    let expected = [[0.0, 0.04], [0.3, 0.26], [0.7, 0.74], [1.0, 0.96]];
    assert_eq!(weak.points.len(), expected.len());
    for (point, expected) in weak.points.iter().zip(expected) {
        assert_eq!(point[0], expected[0]);
        assert!((point[1] - expected[1]).abs() < 1.0e-6, "{weak:?}");
    }
    // Towards a straight preset the photo's own curve fades out.
    let fading = blended_curve(&curve, &straight, 0.6);
    for (point, expected) in fading.points.iter().zip(expected) {
        assert!((point[1] - expected[1]).abs() < 1.0e-6, "{fading:?}");
    }
    assert_eq!(blended_curve(&straight, &curve, 0.0), straight);
    assert_eq!(blended_curve(&straight, &curve, 1.0), curve);
}

#[test]
fn a_weak_curve_with_ends_moved_inwards_stays_near_the_straight_line() {
    let straight = ToneCurve::default();
    // Sixteen points leave no room for more.
    let full = ToneCurve {
        points: (0..16)
            .map(|index| 0.1 + 0.05 * index as f32)
            .map(|x| [x, x * x])
            .collect(),
    };
    let crushed = ToneCurve {
        points: vec![[0.2, 0.0], [0.5, 0.6], [0.995, 0.9]],
    };
    for curve in [full, crushed] {
        curve.validate().expect("valid");
        for step in 0..=100 {
            let input = step as f32 / 100.0;
            let weak = blended_curve(&straight, &curve, 0.01).evaluate(input);
            assert!((weak - input).abs() < 0.02, "{input} became {weak}");
        }
    }
}

#[test]
fn a_curve_with_ends_moved_inwards_does_not_jump_at_full_strength() {
    let straight = ToneCurve::default();
    let curves = [
        (vec![[0.2, 0.0], [0.5, 0.6], [1.0, 1.0]], 0.015),
        (vec![[0.0, 0.0], [0.5, 0.4], [0.8, 1.0]], 0.015),
        (vec![[0.2, 0.1], [0.7, 0.9]], 0.015),
        // Nearly a step, with no room for a point that keeps the corner.
        (vec![[0.3, 0.0], [0.315, 0.2], [1.0, 1.0]], 0.03),
    ];
    for (points, tolerance) in curves {
        let curve = ToneCurve { points };
        curve.validate().expect("valid");
        let nearly = blended_curve(&straight, &curve, 0.999);
        for step in 0..=1_000 {
            let input = step as f32 / 1_000.0;
            let (before, after) = (nearly.evaluate(input), curve.evaluate(input));
            assert!(
                (before - after).abs() < tolerance,
                "{curve:?} at {input}: {before} becomes {after}"
            );
        }
    }
}

#[test]
fn a_blended_curve_is_valid_when_a_point_nearly_leaves_room_for_the_corner() {
    let curve = ToneCurve {
        points: vec![[0.2, 0.0], [0.21995, 0.5], [1.0, 1.0]],
    };
    curve.validate().expect("valid");
    // Validates the blend.
    blended_curve(&ToneCurve::default(), &curve, 0.5);
}

#[test]
fn blend_switches_non_numeric_fields_at_half_strength() {
    let base = EditRecipe::default();
    let preset = fully_edited();
    let sections = [
        RecipeSection::Optics,
        RecipeSection::Geometry,
        RecipeSection::LocalMasks,
        RecipeSection::Retouch,
        RecipeSection::ColorProfile,
        RecipeSection::CameraLook,
    ];

    let below = blend_sections(&base, &preset, &sections, 0.49);
    assert_eq!(below, base);

    let at = blend_sections(&base, &preset, &sections, 0.5);
    assert_eq!(at.optics, preset.optics);
    assert_eq!(at.geometry, preset.geometry);
    assert_eq!(at.local, preset.local);
    assert_eq!(at.retouch, preset.retouch);
    assert_eq!(at.color.camera_profile, preset.color.camera_profile);
    assert_eq!(at.rendering, preset.rendering);
}

#[test]
fn blend_mixes_numbers_and_switches_flags_inside_one_section() {
    let base = EditRecipe::default();
    let preset = fully_edited();

    // Sharpening: the amount is part way while the switch has not flipped yet.
    let early = blend_sections(&base, &preset, &[RecipeSection::CaptureSharpening], 0.4);
    assert!(!early.capture_sharpening.enabled);
    assert!(
        (early.capture_sharpening.amount
            - (base.capture_sharpening.amount
                + (preset.capture_sharpening.amount - base.capture_sharpening.amount) * 0.4))
            .abs()
            < 1.0e-6
    );
    let late = blend_sections(&base, &preset, &[RecipeSection::CaptureSharpening], 0.6);
    assert!(late.capture_sharpening.enabled);

    // Highlight reconstruction: the method switches, the thresholds mix.
    let below = blend_sections(
        &base,
        &preset,
        &[RecipeSection::HighlightReconstruction],
        0.4,
    );
    assert_eq!(below.raw.highlights.method, base.raw.highlights.method);
    assert_ne!(
        below.raw.highlights.clip.threshold,
        base.raw.highlights.clip.threshold
    );
    let above = blend_sections(
        &base,
        &preset,
        &[RecipeSection::HighlightReconstruction],
        0.6,
    );
    assert_eq!(above.raw.highlights.method, HighlightMethod::Clip);
}

#[test]
fn blend_rounds_counts_to_the_nearest_whole_number() {
    let mut base = EditRecipe::default();
    base.false_color.steps = 1;
    let mut preset = EditRecipe::default();
    preset.false_color.steps = 4;
    for (amount, steps) in [(0.1, 1), (0.2, 2), (0.5, 3), (0.9, 4)] {
        let blended = blend_sections(&base, &preset, &[RecipeSection::FalseColor], amount);
        assert_eq!(blended.false_color.steps, steps, "at amount {amount}");
    }
}

#[test]
fn blend_white_balance_mixes_within_a_mode_and_switches_between_modes() {
    let mut base = EditRecipe::default();
    base.color.white_balance = WhiteBalance::TemperatureTint {
        temperature: 5000.0,
        tint: 10.0,
    };
    let mut preset = base.clone();
    preset.color.white_balance = WhiteBalance::TemperatureTint {
        temperature: 6000.0,
        tint: -10.0,
    };
    let section = [RecipeSection::WhiteBalance];

    let mixed = blend_sections(&base, &preset, &section, 0.25);
    assert_eq!(
        mixed.color.white_balance,
        WhiteBalance::TemperatureTint {
            temperature: 5250.0,
            tint: 5.0
        }
    );

    preset.color.white_balance = WhiteBalance::AsShot;
    assert_eq!(
        blend_sections(&base, &preset, &section, 0.4)
            .color
            .white_balance,
        base.color.white_balance
    );
    assert_eq!(
        blend_sections(&base, &preset, &section, 0.5)
            .color
            .white_balance,
        WhiteBalance::AsShot
    );
}

#[test]
fn a_blend_of_valid_recipes_is_valid() {
    let base = EditRecipe::default();
    let preset = fully_edited();
    preset.validate().expect("fixture is valid");
    for amount in [0.0, 0.3, 0.5, 0.7, 1.0] {
        blend_sections(&base, &preset, &RecipeSection::ALL, amount)
            .validate()
            .unwrap_or_else(|error| panic!("invalid at {amount}: {error:?}"));
    }
}

#[test]
fn changed_sections_lists_exactly_the_edited_sections() {
    let defaults = EditRecipe::default();
    assert!(changed_sections(&defaults, &defaults).is_empty());

    let mut recipe = defaults.clone();
    recipe.light.exposure_ev = 0.5;
    recipe.presence.clarity = 20.0;
    assert_eq!(
        changed_sections(&recipe, &defaults),
        [RecipeSection::Tone, RecipeSection::Presence]
    );

    // Every section of a fully edited recipe differs from the defaults.
    assert_eq!(
        changed_sections(&fully_edited(), &defaults),
        RecipeSection::ALL
    );
}

#[test]
fn section_names_round_trip_through_serde_and_have_labels() {
    for section in RecipeSection::ALL {
        let json = serde_json::to_string(&section).expect("serialize section");
        assert_eq!(
            serde_json::from_str::<RecipeSection>(&json).expect("deserialize section"),
            section
        );
        assert!(!section.label().is_empty());
    }
    assert_eq!(
        serde_json::to_string(&RecipeSection::HighlightReconstruction).expect("serialize section"),
        "\"highlight_reconstruction\""
    );
}

#[test]
fn the_tone_curve_section_resets_and_blends_the_channel_curves_too() {
    let defaults = EditRecipe::default();
    let mut edited = EditRecipe::default();
    edited.light.channel_curves.green = ToneCurve::through(&[[0.4, 0.6]]);
    let section = [RecipeSection::ToneCurve];
    assert!(RecipeSection::ToneCurve.is_changed(&edited, &defaults));
    assert!(!RecipeSection::Tone.is_changed(&edited, &defaults));
    assert_eq!(
        copy_sections(&edited, &defaults, &section)
            .light
            .channel_curves,
        defaults.light.channel_curves
    );
    // Points at the same inputs move halfway; the curves differ in outputs only.
    let mut base = EditRecipe::default();
    base.light.channel_curves.green = ToneCurve::through(&[[0.4, 0.4]]);
    let half = blend_sections(&base, &edited, &section, 0.5);
    let point = half.light.channel_curves.green.points[1];
    assert_eq!(point[0], 0.4);
    assert!((point[1] - 0.5).abs() < 1.0e-6, "{point:?}");
}
