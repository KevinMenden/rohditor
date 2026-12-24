//! The preview cache level before the plugins: which changes keep it, and that a render from it
//! is the one a fresh cache gives.

use rohditor_edit::{EditRecipe, PluginParamValue};

use super::comparison_tests::Lanes;
use super::*;
use crate::coordinator::test_support::{fixture_plugin_recipe, fixture_plugin_set};

fn lanes() -> Lanes {
    let mut lanes = Lanes::new();
    lanes.pipeline = CpuPipeline::default().with_plugins(fixture_plugin_set());
    lanes
}

/// The preview the edited lane holds for `recipe`.
fn picture(lanes: &Lanes, recipe: &EditRecipe) -> Vec<u8> {
    let keys = lanes.keys(PreviewLane::Edited, recipe);
    let shown = lanes.cache.adjusted(&keys).expect("a rendered preview");
    shown.image.data().to_vec()
}

/// What `recipe` looks like without anything kept from earlier renders.
fn fresh(lanes: &Lanes, recipe: &EditRecipe) -> Vec<u8> {
    let mut other = Lanes::new();
    other.pipeline = lanes.pipeline.clone();
    other.edit(recipe);
    picture(&other, recipe)
}

fn gain(recipe: &mut EditRecipe, value: f32) {
    let value = PluginParamValue::Number(value);
    recipe.plugins[0].params.insert("gain".to_owned(), value);
}

#[test]
fn a_plugin_slider_starts_from_the_frame_before_the_plugins() {
    let mut lanes = lanes();
    let mut recipe = fixture_plugin_recipe();
    assert!(!lanes.edit(&recipe).plugin_input);
    let first = picture(&lanes, &recipe);

    gain(&mut recipe, 0.5);
    let hits = lanes.edit(&recipe);
    assert!(hits.demosaiced && hits.plugin_input && !hits.adjusted);
    assert_ne!(picture(&lanes, &recipe), first);
    assert_eq!(picture(&lanes, &recipe), fresh(&lanes, &recipe));
}

#[test]
fn only_settings_before_the_plugins_drop_the_frame() {
    /// A change, and whether the frame before the plugins outlives it.
    type Case = (fn(&mut EditRecipe), bool);
    let changes: [Case; 8] = [
        (|recipe| recipe.presence.dehaze = 0.5, true),
        (|recipe| recipe.effects.vignette.amount = -0.5, true),
        (|recipe| recipe.geometry.straighten_degrees = 2.0, true),
        (|recipe| recipe.plugins[1].enabled = false, true),
        (|recipe| recipe.plugins.swap(0, 1), true),
        (|recipe| recipe.light.exposure_ev = 0.7, false),
        (|recipe| recipe.color.saturation = 0.2, false),
        (
            |recipe| {
                recipe.color.white_balance = rohditor_edit::WhiteBalance::ManualMultipliers {
                    red: 1.6,
                    green: 1.0,
                    blue: 1.3,
                };
            },
            false,
        ),
    ];
    for (index, (change, kept)) in changes.into_iter().enumerate() {
        let mut lanes = lanes();
        let mut recipe = fixture_plugin_recipe();
        let mut shift = recipe.plugins[0].clone();
        shift.instance_id = "shift".to_owned();
        shift.contribution = "shift".to_owned();
        shift.params.clear();
        recipe.plugins.push(shift);
        lanes.edit(&recipe);
        change(&mut recipe);
        let hits = lanes.edit(&recipe);
        assert_eq!(hits.plugin_input, kept, "change {index}");
        assert!(!hits.adjusted, "change {index}");
        let expected = fresh(&lanes, &recipe);
        assert_eq!(picture(&lanes, &recipe), expected, "change {index}");
    }
}

#[test]
fn the_frame_is_counted_and_goes_with_the_last_plugin_edit() {
    let mut lanes = lanes();
    let mut recipe = fixture_plugin_recipe();
    lanes.edit(&recipe);
    let with_plugin = lanes.cache.resident_bytes();
    recipe.plugins[0].enabled = false;
    assert!(lanes.edit(&recipe).plugin_input);
    // The 4 x 4 fixture as f32 RGB.
    assert_eq!(with_plugin - lanes.cache.resident_bytes(), 4 * 4 * 12);
    gain(&mut recipe, 1.0);
    recipe.plugins[0].enabled = true;
    assert!(!lanes.edit(&recipe).plugin_input);
}

#[test]
fn the_before_neither_uses_nor_drops_the_frame_of_the_edit() {
    let mut lanes = lanes();
    let mut recipe = fixture_plugin_recipe();
    lanes.edit(&recipe);
    assert!(!lanes.before(&recipe).plugin_input);
    gain(&mut recipe, 0.5);
    assert!(lanes.edit(&recipe).plugin_input);
}
