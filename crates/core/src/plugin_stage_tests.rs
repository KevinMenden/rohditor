//! The plugin stage against the plugin host's test component (`gain` multiplies, `shift` reads
//! its neighbors across tile borders, `trap` crashes).

#![allow(clippy::unwrap_used)]

use std::path::Path;

use rohditor_image::LinearRgbSpace;
use rohditor_plugin::{COMPONENT_FILE, Limits, MANIFEST_FILE, PluginHost};

use super::*;

/// Id of the test component's manifest.
const PLUGIN_ID: &str = "test.fixture";

/// The test component of `crates/plugin` (rebuilt by its `tests/fixtures/build.sh`).
pub(crate) fn fixture_plugin() -> Arc<Plugin> {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("../plugin/tests/fixtures/test-plugin");
    Arc::new(PluginHost::new(None).unwrap().load(&dir).unwrap())
}

fn fixture_plugin_with_id(id: &str) -> (tempfile::TempDir, Arc<Plugin>) {
    let source = Path::new(env!("CARGO_MANIFEST_DIR")).join("../plugin/tests/fixtures/test-plugin");
    let dir = tempfile::tempdir().unwrap();
    std::fs::copy(source.join(COMPONENT_FILE), dir.path().join(COMPONENT_FILE)).unwrap();
    let manifest = std::fs::read_to_string(source.join(MANIFEST_FILE))
        .unwrap()
        .replace("id = \"test.fixture\"", &format!("id = \"{id}\""));
    std::fs::write(dir.path().join(MANIFEST_FILE), manifest).unwrap();
    let plugin = PluginHost::new(None).unwrap().load(dir.path()).unwrap();
    (dir, Arc::new(plugin))
}

/// A set running `plugin` in small tiles, so a frame crosses several tile borders.
pub(crate) fn fixture_set(plugin: &Arc<Plugin>) -> PluginSet {
    PluginSet::default()
        .with_plugin(Arc::clone(plugin))
        .with_options(RunOptions {
            threads: 2,
            tile_size: 5,
            limits: Limits::default(),
        })
}

pub(crate) fn edit(instance: &str, contribution: &str, gain: Option<f32>) -> PluginEdit {
    PluginEdit {
        instance_id: instance.to_owned(),
        plugin_id: PLUGIN_ID.to_owned(),
        contribution: contribution.to_owned(),
        plugin_version: "0.1.0".to_owned(),
        enabled: true,
        params: gain
            .map(|gain| ("gain".to_owned(), PluginParamValue::Number(gain)))
            .into_iter()
            .collect(),
    }
}

fn recipe_with(edits: Vec<PluginEdit>) -> EditRecipe {
    EditRecipe {
        plugins: edits,
        ..EditRecipe::default()
    }
}

/// A frame of 13 x 7 pixels in rows of 50 samples (padding after each row), every sample
/// different, so a misplaced row, tile or channel shows.
fn frame() -> LinearRgbImage<f32> {
    ramp(13, 7, 50)
}

fn ramp(width: usize, height: usize, stride: usize) -> LinearRgbImage<f32> {
    let mut data = vec![-9.0; stride * height];
    for y in 0..height {
        for x in 0..width * 3 {
            data[y * stride + x] = (y * 100 + x) as f32 * 0.01 + 0.1;
        }
    }
    LinearRgbImage::new(width, height, stride, LinearRgbSpace::Rec2020D65, data).unwrap()
}

fn pixel(image: &LinearRgbImage<f32>, x: usize, y: usize) -> [f32; 3] {
    let i = y * image.row_stride() + x * 3;
    image.data()[i..i + 3].try_into().unwrap()
}

fn run(
    image: &mut LinearRgbImage<f32>,
    recipe: &EditRecipe,
    plugins: &PluginSet,
) -> Result<(), PipelineError> {
    apply_plugin_edits(image, recipe, plugins, &CancellationToken::new())
}

#[test]
fn an_edit_changes_every_pixel_and_leaves_the_row_padding_alone() {
    let plugin = fixture_plugin();
    let before = frame();
    let mut image = before.clone();
    run(
        &mut image,
        &recipe_with(vec![edit("a", "gain", Some(2.0))]),
        &fixture_set(&plugin),
    )
    .unwrap();
    for (x, y) in [(0, 0), (4, 0), (5, 3), (12, 6), (7, 5)] {
        let expected = pixel(&before, x, y).map(|v| v * 2.0);
        assert_eq!(pixel(&image, x, y), expected, "pixel ({x}, {y})");
    }
    // Samples between the end of a row and the next row start are not the stage's to change.
    assert_eq!(image.data()[13 * 3], -9.0);
    assert_eq!(image.row_stride(), before.row_stride());
}

#[test]
fn edits_run_in_recipe_order_and_a_switched_off_edit_does_not_run() {
    let plugin = fixture_plugin();
    let mut off = edit("off", "gain", Some(100.0));
    off.enabled = false;
    let recipe = recipe_with(vec![
        edit("a", "gain", Some(2.0)),
        off,
        edit("b", "gain", Some(3.0)),
    ]);
    let before = frame();
    let mut image = before.clone();
    run(&mut image, &recipe, &fixture_set(&plugin)).unwrap();
    assert_eq!(pixel(&image, 9, 4), pixel(&before, 9, 4).map(|v| v * 6.0));
}

#[test]
fn a_plugin_that_looks_at_its_neighbors_sees_across_tile_borders() {
    // `shift` outputs the pixel one to the right and two above (clamped at the frame edge),
    // and tiles are 5 pixels wide, so most pixels read a neighbor in another tile.
    let plugin = fixture_plugin();
    let before = frame();
    let mut image = before.clone();
    run(
        &mut image,
        &recipe_with(vec![edit("s", "shift", None)]),
        &fixture_set(&plugin),
    )
    .unwrap();
    for (x, y) in [(0_usize, 0_usize), (3, 2), (4, 5), (9, 3), (11, 6), (12, 4)] {
        let source = (x + 1).min(12);
        let expected = pixel(&before, source, y.saturating_sub(2));
        assert_eq!(pixel(&image, x, y), expected, "pixel ({x}, {y})");
    }
}

#[test]
fn edits_the_set_cannot_run_are_skipped() {
    let before = frame();
    let recipe = recipe_with(vec![edit("a", "gain", Some(2.0))]);
    let mut image = before.clone();
    // No plugin loaded at all.
    run(&mut image, &recipe, &PluginSet::default()).unwrap();
    assert_eq!(image, before);
    assert!(!has_runnable_edits(&recipe, &PluginSet::default()));
    assert_eq!(plugin_stage_bytes(&recipe, &PluginSet::default(), 13, 7), 0);
    // A recipe from another plugin version, or with a contribution this version lacks, is not
    // a failed render either.
    let plugin = fixture_plugin();
    let set = fixture_set(&plugin);
    for recipe in [
        recipe_with(vec![edit("a", "no-such-adjustment", None)]),
        recipe_with(vec![edit("a", "gain", Some(99.0))]),
    ] {
        let mut image = before.clone();
        run(&mut image, &recipe, &set).unwrap();
        assert_eq!(image, before);
    }
    assert!(plugin.fault().is_none());
}

#[test]
fn cache_provenance_tracks_reload_missing_and_unrelated_plugins() {
    let recipe = recipe_with(vec![edit("a", "gain", Some(2.0))]);
    let missing = PluginSet::default();
    let first = fixture_plugin();
    let first_set = fixture_set(&first);
    let first_key = first_set.cache_provenance(&recipe);

    assert_ne!(first_key, missing.cache_provenance(&recipe));
    assert_eq!(first_key, first_set.clone().cache_provenance(&recipe));

    let reloaded = fixture_plugin();
    let reloaded_set = fixture_set(&reloaded);
    assert_ne!(first_key, reloaded_set.cache_provenance(&recipe));
    assert_ne!(
        missing.cache_provenance(&recipe),
        reloaded_set.cache_provenance(&recipe),
        "remove and reinstall must not resurrect the missing key"
    );

    let (_dir, unrelated) = fixture_plugin_with_id("other.fixture");
    let with_unrelated = first_set.clone().with_plugin(unrelated);
    assert_eq!(first_key, with_unrelated.cache_provenance(&recipe));

    let mut disabled = recipe.clone();
    disabled.plugins[0].enabled = false;
    assert_eq!(
        first_set.cache_provenance(&disabled),
        missing.cache_provenance(&disabled),
        "switched-off recipe edits stay out of the key"
    );
}

#[test]
fn cache_provenance_covers_edit_identity_bit_exact_params_and_order() {
    let plugin = fixture_plugin();
    let set = fixture_set(&plugin);
    let original = recipe_with(vec![edit("a", "gain", Some(2.0)), edit("b", "shift", None)]);
    let key = set.cache_provenance(&original);

    let mut changed = original.clone();
    changed.plugins[0].instance_id = "renamed".to_owned();
    assert_ne!(key, set.cache_provenance(&changed));
    let mut changed = original.clone();
    changed.plugins[0].contribution = "coords".to_owned();
    assert_ne!(key, set.cache_provenance(&changed));
    let mut changed = original.clone();
    changed.plugins[0].plugin_version = "0.2.0".to_owned();
    assert_ne!(key, set.cache_provenance(&changed));
    let mut changed = original.clone();
    changed.plugins.reverse();
    assert_ne!(key, set.cache_provenance(&changed), "execution order");

    let mut with_disabled = original.clone();
    let mut off = edit("off", "gain", Some(100.0));
    off.enabled = false;
    with_disabled.plugins.push(off);
    assert_eq!(key, set.cache_provenance(&with_disabled));

    let number = |value| recipe_with(vec![edit("a", "gain", Some(value))]);
    assert_ne!(
        set.cache_provenance(&number(0.0)),
        set.cache_provenance(&number(-0.0)),
        "numeric parameters use their bits, not float equality"
    );
    let mut toggle = edit("a", "gain", None);
    toggle
        .params
        .insert("toggle".to_owned(), PluginParamValue::Toggle(true));
    let mut choice = toggle.clone();
    choice
        .params
        .insert("choice".to_owned(), PluginParamValue::Choice(2));
    assert_ne!(
        set.cache_provenance(&recipe_with(vec![toggle.clone()])),
        set.cache_provenance(&recipe_with(vec![choice.clone()]))
    );
    let mut toggled = toggle.clone();
    toggled
        .params
        .insert("toggle".to_owned(), PluginParamValue::Toggle(false));
    assert_ne!(
        set.cache_provenance(&recipe_with(vec![toggle])),
        set.cache_provenance(&recipe_with(vec![toggled]))
    );
    let mut chosen = choice.clone();
    chosen
        .params
        .insert("choice".to_owned(), PluginParamValue::Choice(3));
    assert_ne!(
        set.cache_provenance(&recipe_with(vec![choice])),
        set.cache_provenance(&recipe_with(vec![chosen]))
    );
}

#[test]
fn a_crashing_plugin_fails_its_partial_render_then_is_skipped() {
    let plugin = fixture_plugin();
    let set = fixture_set(&plugin);
    let before = frame();
    let recipe = recipe_with(vec![
        edit("bad", "trap", None),
        edit("good", "gain", Some(2.0)),
    ]);
    let mut image = before.clone();
    let runnable_key = set.cache_provenance(&recipe);
    // The crash disables the whole plugin, but its partial frame is not accepted.
    assert!(matches!(
        run(&mut image, &recipe, &set),
        Err(PipelineError::PluginFault { .. })
    ));
    assert_eq!(image, before);
    assert!(plugin.fault().is_some());
    assert_ne!(
        runnable_key,
        set.cache_provenance(&recipe),
        "the fault changes subsequent adjusted-cache keys"
    );
    assert!(!has_runnable_edits(&recipe, &set));
    // The next render does not try the plugin again.
    run(&mut image, &recipe, &set).unwrap();
    assert_eq!(image, before);
}

#[test]
fn cancelling_stops_the_stage_and_keeps_the_plugin() {
    let plugin = fixture_plugin();
    let set = fixture_set(&plugin);
    let recipe = recipe_with(vec![edit("a", "gain", Some(2.0))]);
    let token = CancellationToken::new();
    token.cancel();
    let mut image = frame();
    let result = apply_plugin_edits(&mut image, &recipe, &set, &token);
    assert!(matches!(result, Err(PipelineError::Cancelled)));
    assert!(plugin.fault().is_none());
    assert!(has_runnable_edits(&recipe, &set));
}

#[test]
fn the_stage_budgets_one_frame_for_the_result() {
    let plugin = fixture_plugin();
    let recipe = recipe_with(vec![edit("a", "gain", Some(2.0))]);
    assert_eq!(
        plugin_stage_bytes(&recipe, &fixture_set(&plugin), 1_000, 500),
        1_000 * 500 * 12
    );
}

/// Two edits that together multiply by 6.
fn stacked_gains() -> EditRecipe {
    recipe_with(vec![
        edit("a", "gain", Some(2.0)),
        edit("b", "gain", Some(3.0)),
    ])
}

#[test]
fn only_a_stacked_chain_is_reduced_and_only_while_dragging() {
    let plugin = fixture_plugin();
    let exact = fixture_set(&plugin);
    let dragging = exact.clone().for_dragging();
    let one = recipe_with(vec![edit("a", "gain", Some(2.0))]);
    assert!(!exact.reduces(&stacked_gains()));
    assert!(dragging.reduces(&stacked_gains()));
    assert!(!dragging.reduces(&one));

    // An edit that does not run costs nothing, so it does not count.
    let mut switched_off = stacked_gains();
    switched_off.plugins[1].enabled = false;
    assert!(!dragging.reduces(&switched_off));
    let mut missing = stacked_gains();
    missing.plugins[1].plugin_id = "not.installed".to_owned();
    assert!(!dragging.reduces(&missing));

    // A reduced frame must never be served from the cache as the exact one. One that was not
    // reduced is the same frame.
    assert_ne!(
        exact.cache_provenance(&stacked_gains()),
        dragging.cache_provenance(&stacked_gains())
    );
    assert_eq!(
        exact.cache_provenance(&one),
        dragging.cache_provenance(&one)
    );
}

#[test]
fn a_reduced_chain_keeps_the_frame_size_and_where_things_are() {
    let plugin = fixture_plugin();
    let set = fixture_set(&plugin).for_dragging();
    // An odd size works too, with rows and columns that do not pair up.
    let mut odd = frame();
    run(&mut odd, &stacked_gains(), &set).unwrap();
    assert_eq!((odd.width(), odd.height()), (13, 7));

    let before = ramp(14, 8, 50);
    let mut image = before.clone();
    run(&mut image, &stacked_gains(), &set).unwrap();
    assert_eq!((image.width(), image.height()), (14, 8));
    assert_eq!(image.data()[14 * 3], -9.0, "row padding");
    // The frame is a ramp in both directions, which halving and enlarging keeps away from the
    // edges. A shift by half a pixel would be off by 3.0 vertically and 0.09 horizontally.
    for (x, y) in [(3, 2), (6, 3), (9, 4)] {
        for (value, before) in pixel(&image, x, y).into_iter().zip(pixel(&before, x, y)) {
            let expected = before * 6.0;
            assert!(
                (value - expected).abs() < 0.01,
                "pixel ({x}, {y}): {value} instead of {expected}"
            );
        }
    }
}

#[test]
fn a_reduced_chain_runs_on_a_frame_of_one_pixel() {
    let plugin = fixture_plugin();
    let data = vec![0.25, -0.5, 2.0];
    let mut image = LinearRgbImage::new(1, 1, 3, LinearRgbSpace::Rec2020D65, data).unwrap();
    let set = fixture_set(&plugin).for_dragging();
    run(&mut image, &stacked_gains(), &set).unwrap();
    assert_eq!(image.data(), [1.5, -3.0, 12.0]);
}

#[test]
fn a_fault_in_a_reduced_chain_leaves_the_frame_alone() {
    let plugin = fixture_plugin();
    let recipe = recipe_with(vec![edit("a", "gain", Some(2.0)), edit("t", "trap", None)]);
    let before = frame();
    let mut image = before.clone();
    let result = run(&mut image, &recipe, &fixture_set(&plugin).for_dragging());
    assert!(matches!(result, Err(PipelineError::PluginFault { .. })));
    assert_eq!(image.data(), before.data());
}
