//! The plugin stage against the plugin host's test component (`gain` multiplies, `shift` reads
//! its neighbors across tile borders, `trap` crashes).

#![allow(clippy::unwrap_used)]

use std::path::Path;

use rohditor_image::LinearRgbSpace;
use rohditor_plugin::{Limits, PluginHost};

use super::*;

/// Id of the test component's manifest.
const PLUGIN_ID: &str = "test.fixture";

/// The test component of `crates/plugin` (rebuilt by its `tests/fixtures/build.sh`).
pub(crate) fn fixture_plugin() -> Arc<Plugin> {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("../plugin/tests/fixtures/test-plugin");
    Arc::new(PluginHost::new(None).unwrap().load(&dir).unwrap())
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
    let (width, height, stride) = (13, 7, 50);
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
fn a_crashing_plugin_is_skipped_and_stays_off() {
    let plugin = fixture_plugin();
    let set = fixture_set(&plugin);
    let before = frame();
    let recipe = recipe_with(vec![
        edit("bad", "trap", None),
        edit("good", "gain", Some(2.0)),
    ]);
    let mut image = before.clone();
    // The crash disables the whole plugin, so the later edit of the same plugin is skipped too.
    run(&mut image, &recipe, &set).unwrap();
    assert_eq!(image, before);
    assert!(plugin.fault().is_some());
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
