// Tests unwrap freely; a failure panics with a useful backtrace anyway.
#![allow(clippy::unwrap_used)]

use rohditor_edit::EditRecipe;

use super::*;
use crate::named_files::NamedFile as _;
use crate::presets::Preset;

/// Sets contrast, a vibrance and black and white mode, and has values it does not set.
fn partial() -> Preset {
    let mut recipe = EditRecipe::default();
    recipe.light.contrast = 0.4;
    recipe.light.exposure_ev = 3.0;
    recipe.color.vibrance = 0.2;
    recipe.color.black_and_white.enabled = true;
    recipe.color.black_and_white.mixer[2] = 0.7;
    let covered = Covered {
        sections: Vec::new(),
        parameters: vec![
            Parameter::Vibrance,
            Parameter::Contrast,
            Parameter::Vibrance,
        ],
        black_and_white_mode: true,
    };
    Preset::covering("Partial", &recipe, &covered).unwrap()
}

fn photo() -> EditRecipe {
    let mut photo = EditRecipe::default();
    photo.light.exposure_ev = 1.5;
    photo.light.contrast = -0.2;
    photo.color.saturation = 1.3;
    photo.color.black_and_white.mixer[5] = -0.3;
    photo
}

#[test]
fn single_values_leave_the_rest_of_their_sections_alone() {
    let mut expected = photo();
    expected.light.contrast = 0.4;
    expected.color.vibrance = 0.2;
    expected.color.black_and_white.enabled = true;
    let applied = partial().apply(&photo(), &ApplyOptions::default());
    assert_eq!(applied, expected);
    assert_eq!(
        partial().sections(),
        [
            RecipeSection::Tone,
            RecipeSection::Saturation,
            RecipeSection::BlackAndWhite
        ]
    );
}

#[test]
fn the_amount_blends_single_values() {
    let at = |amount| {
        let options = ApplyOptions {
            amount,
            ..ApplyOptions::default()
        };
        partial().apply(&photo(), &options)
    };
    assert_eq!(at(0.0), photo());
    let quarter = at(0.25);
    assert!((quarter.light.contrast + 0.05).abs() < 1.0e-6);
    assert_eq!(quarter.light.exposure_ev, 1.5);
    assert!(!quarter.color.black_and_white.enabled);
    assert!(at(0.5).color.black_and_white.enabled);
}

#[test]
fn sections_that_are_not_applied_keep_their_single_values() {
    let options = ApplyOptions {
        sections: Some(vec![RecipeSection::Tone, RecipeSection::Saturation]),
        unavailable: vec![RecipeSection::Saturation],
        ..ApplyOptions::default()
    };
    let mut expected = photo();
    expected.light.contrast = 0.4;
    assert_eq!(partial().apply(&photo(), &options), expected);
}

#[test]
fn values_of_a_section_that_is_covered_as_a_whole_are_not_listed_again() {
    let covered = Covered {
        sections: vec![RecipeSection::BlackAndWhite, RecipeSection::Tone],
        parameters: vec![Parameter::Clarity, Parameter::Contrast],
        black_and_white_mode: true,
    };
    let normalized = Covered {
        sections: vec![RecipeSection::Tone, RecipeSection::BlackAndWhite],
        parameters: vec![Parameter::Clarity],
        black_and_white_mode: false,
    };
    assert_eq!(covered.normalized(), normalized);
}

#[test]
fn auto_tone_measures_the_photo_with_the_values_the_preset_does_not_set() {
    let preset = partial().with_auto_tone(true);
    let mut base = photo();
    base.light.whites = 0.3;
    let measured = preset.without_look(&base, &ApplyOptions::default());
    // Exposure is one of the values that Auto tone finds, contrast one that the preset sets.
    assert_eq!(measured.light.exposure_ev, 0.0);
    assert_eq!(measured.light.contrast, 0.0);
    assert_eq!(measured.light.whites, 0.3);
    assert_eq!(measured.color.saturation, 1.3);
}

#[test]
fn single_values_are_stored_by_name() {
    let json = partial().to_json().unwrap();
    assert_eq!(Preset::from_json(&json).unwrap(), partial());

    let text = String::from_utf8(json).unwrap();
    assert!(text.contains("\"light.contrast\""), "{text}");
    let unknown = text.replace("light.contrast", "light.contrasts");
    let error = Preset::from_json(unknown.as_bytes()).unwrap_err();
    assert_eq!(error, "there is no parameter named \"light.contrasts\"");

    // Presets of whole sections look as they did before.
    let whole = Preset::new("Whole", &photo(), &[RecipeSection::Tone]).unwrap();
    let text = String::from_utf8(whole.to_json().unwrap()).unwrap();
    assert!(!text.contains("parameters") && !text.contains("black_and_white_mode"));
}
