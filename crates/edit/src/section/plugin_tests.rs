//! Blending and copying the Plugins section.

use std::collections::BTreeMap;

use super::*;
use crate::{EditRecipe, PluginEdit, PluginParamValue};

fn edit(instance_id: &str, version: &str, params: &[(&str, PluginParamValue)]) -> PluginEdit {
    PluginEdit {
        instance_id: instance_id.to_owned(),
        plugin_id: "bw.mixer".to_owned(),
        contribution: "mixer".to_owned(),
        plugin_version: version.to_owned(),
        enabled: true,
        params: params
            .iter()
            .map(|(id, value)| ((*id).to_owned(), *value))
            .collect::<BTreeMap<_, _>>(),
    }
}

fn number(edit: &PluginEdit, id: &str) -> Option<f32> {
    match edit.params.get(id) {
        Some(PluginParamValue::Number(number)) => Some(*number),
        _ => None,
    }
}

/// The base has `shared` and `only-base`; the preset has `only-preset` before `shared`, which
/// differs in every kind of value and has a number the base lacks.
fn recipes() -> (EditRecipe, EditRecipe) {
    let base = vec![
        edit(
            "shared",
            "1.0",
            &[
                ("gain", PluginParamValue::Number(0.2)),
                ("invert", PluginParamValue::Toggle(false)),
                ("filter", PluginParamValue::Choice(0)),
            ],
        ),
        edit(
            "only-base",
            "1.0",
            &[("gain", PluginParamValue::Number(3.0))],
        ),
    ];
    let mut shared = edit(
        "shared",
        "2.0",
        &[
            ("gain", PluginParamValue::Number(1.0)),
            ("invert", PluginParamValue::Toggle(true)),
            ("filter", PluginParamValue::Choice(2)),
            ("amount", PluginParamValue::Number(0.6)),
        ],
    );
    shared.enabled = false;
    let preset = vec![
        edit(
            "only-preset",
            "2.0",
            &[("gain", PluginParamValue::Number(-1.0))],
        ),
        shared,
    ];
    let recipe = |plugins| EditRecipe {
        plugins,
        ..EditRecipe::default()
    };
    (recipe(base), recipe(preset))
}

#[test]
fn below_half_the_base_list_stays_and_shared_numbers_move() {
    let (base, preset) = recipes();
    let blended = blend_sections(&base, &preset, &[RecipeSection::Plugins], 0.25).plugins;

    let ids: Vec<_> = blended
        .iter()
        .map(|edit| edit.instance_id.as_str())
        .collect();
    assert_eq!(ids, ["shared", "only-base"]);
    let shared = &blended[0];
    let gain = number(shared, "gain").expect("gain");
    assert!((gain - 0.4).abs() < 1.0e-6, "{gain}");
    assert_eq!(shared.params["invert"], PluginParamValue::Toggle(false));
    assert_eq!(shared.params["filter"], PluginParamValue::Choice(0));
    assert!(!shared.params.contains_key("amount"));
    assert!(shared.enabled);
    assert_eq!(shared.plugin_version, "1.0");
    assert_eq!(blended[1], base.plugins[1]);
}

#[test]
fn from_half_the_preset_list_and_order_take_over_and_shared_numbers_move() {
    let (base, preset) = recipes();
    let blended = blend_sections(&base, &preset, &[RecipeSection::Plugins], 0.75).plugins;

    let ids: Vec<_> = blended
        .iter()
        .map(|edit| edit.instance_id.as_str())
        .collect();
    assert_eq!(ids, ["only-preset", "shared"]);
    assert_eq!(blended[0], preset.plugins[0]);
    let shared = &blended[1];
    let gain = number(shared, "gain").expect("gain");
    assert!((gain - 0.8).abs() < 1.0e-6, "{gain}");
    assert_eq!(shared.params["invert"], PluginParamValue::Toggle(true));
    assert_eq!(shared.params["filter"], PluginParamValue::Choice(2));
    // A number only the preset has is taken as it is.
    assert_eq!(number(shared, "amount"), Some(0.6));
    assert!(!shared.enabled);
    assert_eq!(shared.plugin_version, "2.0");
}

#[test]
fn plugin_blend_ends_are_exact_and_copying_takes_the_source() {
    let (base, preset) = recipes();
    let section = [RecipeSection::Plugins];
    assert_eq!(blend_sections(&base, &preset, &section, 0.0), base);
    assert_eq!(blend_sections(&base, &preset, &section, 1.0), preset);
    assert_eq!(copy_sections(&base, &preset, &section), preset);
    // Resetting the section removes every plugin adjustment.
    assert!(
        copy_sections(&base, &EditRecipe::default(), &section)
            .plugins
            .is_empty()
    );
    for amount in [0.0, 0.3, 0.5, 0.8, 1.0] {
        blend_sections(&base, &preset, &section, amount)
            .validate()
            .unwrap_or_else(|error| panic!("invalid at {amount}: {error:?}"));
    }
}

#[test]
fn numbers_of_another_plugin_under_the_same_instance_id_do_not_mix() {
    let (base, mut preset) = recipes();
    preset.plugins[1].plugin_id = "other.plugin".to_owned();
    let blended = blend_sections(&base, &preset, &[RecipeSection::Plugins], 0.25).plugins;
    assert_eq!(blended[0], base.plugins[0]);
}

#[test]
fn plugin_edits_are_a_changed_section() {
    let defaults = EditRecipe::default();
    let (base, _) = recipes();
    assert_eq!(changed_sections(&base, &defaults), [RecipeSection::Plugins]);
    assert!(!RecipeSection::Plugins.is_photo_specific());
}
