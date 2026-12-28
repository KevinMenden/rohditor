use super::*;
use crate::test_support::{changed_paths, fully_edited};

/// A photo whose defaults are not neutral.
fn photo_defaults() -> EditRecipe {
    let mut defaults = EditRecipe::default();
    defaults.color.white_balance = WhiteBalance::TemperatureTint {
        temperature: 5_200.0,
        tint: -0.2,
    };
    defaults.noise_reduction.chroma = 0.3;
    defaults
}

#[test]
fn every_parameter_changes_only_itself_and_keeps_the_recipe_valid() {
    let defaults = photo_defaults();
    for parameter in Parameter::all() {
        let range = parameter.range();
        let current = parameter.get(&defaults, &defaults);
        // Small enough not to pull the other end of a hue range along.
        let target = if matches!(parameter, Parameter::FalseColorSteps) {
            2.0
        } else if current >= range.maximum {
            // Defaults at the top (the neural denoise strength) can only go down.
            current - (current - range.minimum) * 0.02
        } else {
            current + (range.maximum - current) * 0.02
        };
        let after = parameter.with_value(&defaults, &defaults, target);
        assert_eq!(parameter.get(&after, &defaults), target, "{parameter:?}");
        assert!(parameter.is_changed(&after, &defaults), "{parameter:?}");
        after
            .validate()
            .unwrap_or_else(|error| panic!("{parameter:?}: {error}"));
        for other in Parameter::all().filter(|&other| other != parameter) {
            assert!(
                !other.is_changed(&after, &defaults),
                "{parameter:?} changed {other:?}"
            );
        }
        // It belongs to the section it claims.
        assert_eq!(
            crate::changed_sections(&after, &defaults),
            [parameter.section()],
            "{parameter:?}"
        );
        let back = parameter.with_value(&after, &defaults, current);
        assert_eq!(back, defaults, "{parameter:?}");
    }
}

#[test]
fn every_number_of_a_recipe_is_a_parameter() {
    let defaults = EditRecipe::default();
    let edited = fully_edited();
    let copied = Parameter::all().fold(defaults.clone(), |recipe, parameter| {
        parameter.with_value(&recipe, &defaults, parameter.get(&edited, &defaults))
    });
    // Choices, switches and what has an editor of its own.
    let not_parameters = [
        "recipe.color.camera_profile",
        "recipe.color.white_balance",
        "recipe.color.black_and_white.enabled",
        "recipe.raw.highlights.method",
        "recipe.demosaic",
        "recipe.rendering",
        "recipe.optics",
        "recipe.geometry",
        "recipe.local",
        "recipe.retouch",
        "recipe.light.tone_curve",
        "recipe.light.channel_curves",
        // Its amount exists only while a LUT is chosen.
        "recipe.lut",
        // Plugin parameters are declared by each plugin's manifest.
        "recipe.plugins",
    ];
    for path in changed_paths(&copied, &edited) {
        assert!(
            not_parameters.iter().any(|other| path.starts_with(other)),
            "{path} has no parameter"
        );
    }
}

#[test]
fn white_balance_edits_start_from_the_photos_own_balance() {
    let defaults = photo_defaults();
    let mut recipe = defaults.clone();
    recipe.color.white_balance = WhiteBalance::AsShot;

    let warmer = Parameter::Temperature.with_value(&recipe, &defaults, 7_200.0);
    assert_eq!(
        warmer.color.white_balance,
        WhiteBalance::TemperatureTint {
            temperature: 7_200.0,
            tint: -0.2,
        }
    );
    let greener = Parameter::Tint.with_value(&recipe, &defaults, 0.25);
    assert_eq!(
        greener.color.white_balance,
        WhiteBalance::TemperatureTint {
            temperature: 5_200.0,
            tint: 0.25,
        }
    );
}

#[test]
fn a_balance_without_coordinates_is_changed() {
    let defaults = photo_defaults();
    let multipliers = WhiteBalance::ManualMultipliers {
        red: 1.2,
        green: 1.0,
        blue: 0.9,
    };
    for balance in [WhiteBalance::AsShot, multipliers] {
        let mut recipe = defaults.clone();
        recipe.color.white_balance = balance;
        assert!(Parameter::Temperature.is_changed(&recipe, &defaults));
        assert_eq!(
            crate::changed_sections(&recipe, &defaults),
            [RecipeSection::WhiteBalance]
        );
    }
}

#[test]
fn a_value_is_judged_against_the_photos_default() {
    let defaults = photo_defaults();
    let noise = Parameter::ChromaNoiseReduction;
    assert!(!noise.is_changed(&defaults, &defaults));
    let off = noise.with_value(&defaults, &defaults, 0.0);
    assert!(noise.is_changed(&off, &defaults), "off is an edit here");
}

#[test]
fn rounding_left_by_a_drag_is_not_a_change() {
    let defaults = photo_defaults();
    let almost = Parameter::Exposure.with_value(&defaults, &defaults, 1.0e-6);
    assert_ne!(almost, defaults);
    assert!(!Parameter::Exposure.is_changed(&almost, &defaults));
    assert!(crate::changed_sections(&almost, &defaults).is_empty());
    // One displayed step is.
    let warmer = Parameter::Temperature.with_value(&defaults, &defaults, 5_201.0);
    assert!(Parameter::Temperature.is_changed(&warmer, &defaults));
}

#[test]
fn a_sharpening_amount_of_zero_switches_it_off() {
    let defaults = EditRecipe::default();
    let amount = Parameter::CaptureAmount;
    assert_eq!(amount.get(&defaults, &defaults), 0.0);
    let on = amount.with_value(&defaults, &defaults, 0.3);
    assert!(on.capture_sharpening.enabled);
    assert_eq!(amount.with_value(&on, &defaults, 0.0), defaults);
}

#[test]
fn false_color_steps_are_whole_and_in_range() {
    let defaults = EditRecipe::default();
    let steps = |value| {
        Parameter::FalseColorSteps
            .with_value(&defaults, &defaults, value)
            .false_color
            .steps
    };
    assert_eq!(steps(2.4), 2);
    assert_eq!(steps(99.0), FALSE_COLOR_MAX_STEPS);
    assert_eq!(steps(-1.0), 0);
}

#[test]
fn details_need_their_amount() {
    let mut recipe = EditRecipe::default();
    let defaults = recipe.clone();
    let radius = Parameter::CaptureRadius;
    assert_eq!(radius.depends_on(), Some(Parameter::CaptureAmount));
    assert!(Parameter::CaptureAmount.has_effect(&recipe, &defaults));
    assert!(!radius.has_effect(&recipe, &defaults));
    recipe = Parameter::CaptureAmount.with_value(&recipe, &defaults, 0.3);
    assert!(radius.has_effect(&recipe, &defaults));

    let green = Parameter::DefringeGreenHueEnd;
    assert_eq!(green.depends_on(), Some(Parameter::DefringeGreenAmount));
    recipe.defringe.purple_amount = 0.3;
    assert!(!green.has_effect(&recipe, &defaults));
    recipe.defringe.green_amount = 0.3;
    assert!(green.has_effect(&recipe, &defaults));

    // A vignette darkens with a negative amount.
    let feather = Parameter::VignetteFeather;
    assert!(!feather.has_effect(&recipe, &defaults));
    recipe.effects.vignette.amount = -0.3;
    assert!(feather.has_effect(&recipe, &defaults));
    assert!(!Parameter::GrainSize.has_effect(&recipe, &defaults));
}

#[test]
fn black_and_white_mode_swaps_the_color_controls_for_its_mixer() {
    let defaults = EditRecipe::default();
    let mut recipe = defaults.clone();
    let color = [
        Parameter::Saturation,
        Parameter::Vibrance,
        Parameter::HslHue(2),
    ];
    let mix = Parameter::BlackAndWhiteMix(5);
    assert!(color.iter().all(|p| p.has_effect(&recipe, &defaults)));
    assert!(!mix.has_effect(&recipe, &defaults));

    recipe.color.black_and_white.enabled = true;
    assert!(!color.iter().any(|p| p.has_effect(&recipe, &defaults)));
    assert!(mix.has_effect(&recipe, &defaults));
    assert!(Parameter::GradingShadows(0).has_effect(&recipe, &defaults));
}

#[test]
fn only_the_threshold_of_the_chosen_method_applies() {
    let clip = Parameter::HighlightClipThreshold;
    let detection = Parameter::HighlightDetectionThreshold;
    for (method, applying) in [
        (HighlightMethod::Off, [false, false]),
        (HighlightMethod::Clip, [true, false]),
        (HighlightMethod::Opposed, [false, true]),
    ] {
        let mut recipe = EditRecipe::default();
        recipe.raw.highlights.method = method;
        assert_eq!([clip, detection].map(|p| p.applies(&recipe)), applying);
    }
}

#[test]
fn every_parameter_has_a_unique_well_formed_name_that_round_trips() {
    let mut seen = std::collections::HashSet::new();
    for parameter in Parameter::all() {
        let name = parameter.name();
        assert!(seen.insert(name), "{name} is used twice");
        assert_eq!(Parameter::from_name(name), Some(parameter), "{name}");
        let segments: Vec<_> = name.split('.').collect();
        assert!(segments.len() >= 2, "{name} has no section");
        for segment in segments {
            let words_ok = segment
                .split('-')
                .all(|word| !word.is_empty() && word.bytes().all(|byte| byte.is_ascii_lowercase()));
            assert!(words_ok, "{name} is not lowercase kebab-case");
        }
        assert!(!parameter.description().is_empty(), "{name}");
    }
    assert_eq!(Parameter::from_name("light.exposure-ev"), None);
}

/// Names are a public API: renaming or removing one is a major bump of
/// `PARAMETER_API_VERSION`, adding one a minor bump.
#[test]
fn parameter_names_are_stable() {
    let names: Vec<_> = Parameter::all().map(Parameter::name).collect();
    let expected = [
        "white-balance.temperature",
        "white-balance.tint",
        "light.exposure",
        "light.contrast",
        "light.highlights",
        "light.shadows",
        "light.whites",
        "light.blacks",
        "presence.texture",
        "presence.clarity",
        "presence.dehaze",
        "color.saturation",
        "color.vibrance",
        "highlight-reconstruction.clip-threshold",
        "highlight-reconstruction.detection-threshold",
        "noise-reduction.chroma",
        "noise-reduction.luminance",
        "noise-reduction.luminance-detail",
        "noise-reduction.neural",
        "capture-sharpening.amount",
        "capture-sharpening.radius",
        "capture-sharpening.noise-protection",
        "false-color.steps",
        "defringe.purple.amount",
        "defringe.purple.hue-start",
        "defringe.purple.hue-end",
        "defringe.green.amount",
        "defringe.green.hue-start",
        "defringe.green.hue-end",
        "effects.vignette.amount",
        "effects.vignette.midpoint",
        "effects.vignette.roundness",
        "effects.vignette.feather",
        "effects.vignette.highlight-protection",
        "effects.grain.amount",
        "effects.grain.size",
        "effects.grain.roughness",
        "color.hsl.red.hue",
        "color.hsl.red.saturation",
        "color.hsl.red.luminance",
        "color.hsl.orange.hue",
        "color.hsl.orange.saturation",
        "color.hsl.orange.luminance",
        "color.hsl.yellow.hue",
        "color.hsl.yellow.saturation",
        "color.hsl.yellow.luminance",
        "color.hsl.green.hue",
        "color.hsl.green.saturation",
        "color.hsl.green.luminance",
        "color.hsl.aqua.hue",
        "color.hsl.aqua.saturation",
        "color.hsl.aqua.luminance",
        "color.hsl.blue.hue",
        "color.hsl.blue.saturation",
        "color.hsl.blue.luminance",
        "color.hsl.purple.hue",
        "color.hsl.purple.saturation",
        "color.hsl.purple.luminance",
        "color.hsl.magenta.hue",
        "color.hsl.magenta.saturation",
        "color.hsl.magenta.luminance",
        "color.grading.shadows.red",
        "color.grading.midtones.red",
        "color.grading.highlights.red",
        "color.grading.shadows.green",
        "color.grading.midtones.green",
        "color.grading.highlights.green",
        "color.grading.shadows.blue",
        "color.grading.midtones.blue",
        "color.grading.highlights.blue",
        // Added in 1.2.
        "color.black-and-white.red",
        "color.black-and-white.orange",
        "color.black-and-white.yellow",
        "color.black-and-white.green",
        "color.black-and-white.aqua",
        "color.black-and-white.blue",
        "color.black-and-white.purple",
        "color.black-and-white.magenta",
    ];
    assert_eq!(names, expected);
    // The mask layer parameters, added in 1.1.
    let local: Vec<_> = LocalParameter::ALL.map(LocalParameter::name).to_vec();
    let expected_local = [
        "mask.opacity",
        "light.exposure",
        "white-balance.temperature",
        "white-balance.tint",
        "light.contrast",
        "light.highlights",
        "light.shadows",
        "light.whites",
        "light.blacks",
        "color.saturation",
        "presence.texture",
        "presence.clarity",
        "presence.dehaze",
        "noise-reduction.chroma",
        "noise-reduction.luminance",
        "false-color.steps",
        "capture-sharpening.amount",
        "mask.refine-radius",
        "mask.refine-edges",
    ];
    assert_eq!(local, expected_local);
    assert_eq!(PARAMETER_API_VERSION, (1, 2));
}

#[test]
fn a_patch_sets_absolute_values_clamped_to_the_range() {
    let defaults = photo_defaults();
    let patched = apply_parameter_patch(
        &defaults,
        &defaults,
        [
            ("light.exposure", 0.5),
            ("color.hsl.blue.saturation", 7.0),
            ("light.exposure", 1.25),
        ],
    );
    assert!(patched.rejected.is_empty());
    let recipe = patched.recipe;
    // The later entry wins.
    assert_eq!(recipe.light.exposure_ev, 1.25);
    assert_eq!(
        recipe.color.hsl.channels[5].saturation,
        HSL_SATURATION_RANGE.maximum
    );
    recipe.validate().expect("a patched recipe is valid");
}

#[test]
fn a_patch_reports_unknown_names_and_bad_values_and_leaves_them_out() {
    let defaults = photo_defaults();
    let unknown = apply_parameter_patch(&defaults, &defaults, [("light.brilliance", 0.5)]);
    assert_eq!(unknown.recipe, defaults, "the recipe is untouched");
    assert_eq!(
        unknown.rejected,
        [RejectedPatchEntry {
            name: "light.brilliance".to_owned(),
            reason: PatchRejection::UnknownName,
        }]
    );

    let mixed = apply_parameter_patch(
        &defaults,
        &defaults,
        [
            ("light.contrast", f32::NAN),
            ("nope", 1.0),
            ("light.shadows", 0.3),
        ],
    );
    let reasons: Vec<_> = mixed.rejected.iter().map(|entry| entry.reason).collect();
    assert_eq!(
        reasons,
        [PatchRejection::NotFinite, PatchRejection::UnknownName]
    );
    let mut expected = defaults.clone();
    expected.light.shadows = 0.3;
    assert_eq!(mixed.recipe, expected, "only the valid entry applies");
}

#[test]
fn a_patch_rounds_counts_and_keeps_hue_ranges_valid() {
    let defaults = EditRecipe::default();
    let patched = apply_parameter_patch(
        &defaults,
        &defaults,
        [
            ("false-color.steps", 2.6),
            // Past the current end, which has to follow.
            ("defringe.purple.hue-start", 337.0),
        ],
    );
    assert!(patched.rejected.is_empty());
    let recipe = patched.recipe;
    assert_eq!(recipe.false_color.steps, 3);
    let [start, end] = recipe.defringe.purple_hue;
    assert_eq!(start, 337.0);
    assert!(end >= start + crate::DEFRINGE_MIN_HUE_SPAN, "{end}");
    recipe.validate().expect("a pulled hue range is valid");
}

/// Plugin authors read the names, units and ranges in `wit/named-parameters.md`.
#[test]
fn the_plugin_documentation_lists_every_parameter() {
    let documented = include_str!("../../../../wit/named-parameters.md");
    let table: String = Parameter::all()
        .map(|parameter| {
            let range = parameter.range();
            let unit = match parameter.unit() {
                ParameterUnit::Ev => "stops",
                ParameterUnit::Kelvin => "kelvin",
                ParameterUnit::Degrees => "degrees",
                ParameterUnit::Pixels => "source pixels",
                ParameterUnit::Count => "whole number",
                ParameterUnit::Unitless => "",
            };
            format!(
                "| `{}` | {} to {} | {unit} | {} |\n",
                parameter.name(),
                range.minimum,
                range.maximum,
                parameter.description()
            )
        })
        .collect();
    let rows = documented.lines().filter(|line| line.starts_with("| `"));
    let rows: String = rows.flat_map(|line| [line, "\n"]).collect();
    assert_eq!(
        rows, table,
        "replace the rows of wit/named-parameters.md with:\n{table}"
    );
}
