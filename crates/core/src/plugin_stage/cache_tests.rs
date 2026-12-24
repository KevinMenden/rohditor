//! What the plugin stage keeps between renders: the picture is always the one a fresh run gives,
//! and edits before the changed one do not run again.

#![allow(clippy::unwrap_used)]

use rohditor_edit::PluginParamValue;
use rohditor_image::LinearRgbSpace;

use super::super::apply_plugin_edits;
use super::super::tests::{edit, fixture_plugin, fixture_set};
use super::*;

/// 13 x 7 pixels, every sample different, so that a shifted frame shows.
fn input() -> LinearRgbImage<f32> {
    let data = (0..13 * 7 * 3).map(|i| i as f32 * 0.01 + 0.1).collect();
    LinearRgbImage::new(13, 7, 13 * 3, LinearRgbSpace::Rec2020D65, data).unwrap()
}

fn filled() -> PluginStageCache {
    let mut cache = PluginStageCache::default();
    cache.set_input(input(), None);
    cache
}

fn recipe_with(plugins: Vec<PluginEdit>) -> EditRecipe {
    EditRecipe {
        plugins,
        ..EditRecipe::default()
    }
}

/// Gain, shift, gain: a chain in which the order shows.
fn chain(first: f32, last: f32) -> EditRecipe {
    recipe_with(vec![
        edit("a", "gain", Some(first)),
        edit("s", "shift", None),
        edit("b", "gain", Some(last)),
    ])
}

fn render(
    cache: &mut PluginStageCache,
    recipe: &EditRecipe,
    plugins: &PluginSet,
) -> Result<LinearRgbImage<f32>, PipelineError> {
    // What the workspace holds before does not matter.
    let mut image = input();
    image.data_mut().fill(-7.0);
    cache.apply_plugin_edits(&mut image, recipe, plugins, &CancellationToken::new())?;
    Ok(image)
}

fn fresh(recipe: &EditRecipe, plugins: &PluginSet) -> LinearRgbImage<f32> {
    let mut image = input();
    apply_plugin_edits(&mut image, recipe, plugins, &CancellationToken::new()).unwrap();
    image
}

fn checkpoint(cache: &PluginStageCache) -> Option<(usize, bool)> {
    let kept = cache.checkpoint.as_ref()?;
    Some((kept.edits, kept.reduced))
}

#[test]
fn every_kind_of_change_gives_the_picture_of_a_fresh_run() {
    let exact = fixture_set(&fixture_plugin());
    let dragging = exact.clone().for_dragging();
    let reloaded = fixture_set(&fixture_plugin());
    let none = PluginSet::default();
    let mut switched_off = chain(2.0, 3.0);
    switched_off.plugins[1].enabled = false;
    let mut reordered = chain(2.0, 3.0);
    reordered.plugins.swap(1, 2);
    let mut added = chain(2.0, 3.0);
    added.plugins.push(edit("c", "shift", None));
    let mut removed = chain(2.0, 3.0);
    removed.plugins.remove(0);

    let mut cache = filled();
    for (step, (recipe, plugins)) in [
        (chain(1.0, 1.0), &exact),
        (chain(1.0, 1.5), &exact),
        (chain(1.0, 2.0), &exact),
        (chain(1.0, 2.0), &exact),
        (chain(2.0, 2.0), &exact),
        (chain(2.0, 3.0), &dragging),
        (chain(2.0, 2.5), &dragging),
        (chain(1.5, 2.5), &dragging),
        (chain(1.2, 2.5), &dragging),
        (chain(1.2, 2.5), &exact),
        (switched_off, &exact),
        (chain(2.0, 3.0), &exact),
        (reordered, &exact),
        (added, &exact),
        (chain(2.0, 3.0), &exact),
        (removed, &exact),
        (chain(2.0, 3.0), &none),
        (chain(2.0, 3.0), &reloaded),
    ]
    .into_iter()
    .enumerate()
    {
        let image = render(&mut cache, &recipe, plugins).unwrap();
        assert_eq!(image, fresh(&recipe, plugins), "step {step}");
        assert!(
            cache.buffer_bytes() <= 2 * size_of_val(input().data()),
            "step {step} keeps more than two frames"
        );
    }
}

#[test]
fn a_moving_slider_runs_only_its_plugin_and_the_ones_after_it() {
    let plugins = fixture_set(&fixture_plugin());
    let mut cache = filled();
    render(&mut cache, &chain(2.0, 1.0), &plugins).unwrap();
    assert_eq!(checkpoint(&cache), None, "nothing to compare with yet");
    render(&mut cache, &chain(2.0, 1.1), &plugins).unwrap();
    assert_eq!(checkpoint(&cache), Some((2, false)));

    // Falsify the kept frame and the input: the next render has to start from the former.
    cache.input.as_mut().unwrap().image.data_mut().fill(100.0);
    let kept = cache.checkpoint.as_mut().unwrap();
    kept.image.data_mut().fill(0.5);
    let image = render(&mut cache, &chain(2.0, 3.0), &plugins).unwrap();
    assert!(image.data().iter().all(|&value| value == 1.5));

    // Another slider before it: back to the input.
    let image = render(&mut cache, &chain(1.0, 1.0), &plugins).unwrap();
    assert!(image.data().iter().all(|&value| value == 100.0));
    assert_eq!(checkpoint(&cache), None, "the input is the checkpoint");
}

#[test]
fn an_unchanged_chain_does_not_run_while_a_later_setting_moves() {
    let plugins = fixture_set(&fixture_plugin());
    let mut cache = filled();
    let recipe = chain(2.0, 3.0);
    render(&mut cache, &recipe, &plugins).unwrap();
    render(&mut cache, &recipe, &plugins).unwrap();
    assert_eq!(checkpoint(&cache), Some((3, false)));
    cache
        .checkpoint
        .as_mut()
        .unwrap()
        .image
        .data_mut()
        .fill(0.5);
    let image = render(&mut cache, &recipe, &plugins).unwrap();
    assert!(image.data().iter().all(|&value| value == 0.5));
}

#[test]
fn a_drag_keeps_the_reduced_frame_even_before_the_first_plugin() {
    let plugins = fixture_set(&fixture_plugin()).for_dragging();
    let mut cache = filled();
    render(&mut cache, &chain(1.0, 1.0), &plugins).unwrap();
    render(&mut cache, &chain(1.1, 1.0), &plugins).unwrap();
    assert_eq!(checkpoint(&cache), Some((0, true)));
    let kept = &cache.checkpoint.as_ref().unwrap().image;
    assert_eq!((kept.width(), kept.height()), (7, 4));
}

#[test]
fn a_cancelled_render_keeps_the_frames_for_the_next() {
    let plugins = fixture_set(&fixture_plugin());
    let mut cache = filled();
    render(&mut cache, &chain(2.0, 1.0), &plugins).unwrap();
    render(&mut cache, &chain(2.0, 1.1), &plugins).unwrap();
    let token = CancellationToken::new();
    token.cancel();
    let result = cache.apply_plugin_edits(&mut input(), &chain(2.0, 1.2), &plugins, &token);
    assert!(matches!(result, Err(PipelineError::Cancelled)));
    assert!(cache.has_input());
    assert_eq!(checkpoint(&cache), Some((2, false)));
    let recipe = chain(2.0, 1.3);
    assert_eq!(
        render(&mut cache, &recipe, &plugins).unwrap(),
        fresh(&recipe, &plugins)
    );
}

#[test]
fn after_a_fault_nothing_the_faulted_plugin_made_is_used() {
    let plugins = fixture_set(&fixture_plugin());
    let mut cache = filled();
    let mut recipe = chain(2.0, 1.0);
    render(&mut cache, &recipe, &plugins).unwrap();
    recipe.plugins.push(edit("t", "trap", None));
    assert!(matches!(
        render(&mut cache, &recipe, &plugins),
        Err(PipelineError::PluginFault { .. })
    ));
    assert_eq!(checkpoint(&cache), Some((3, false)));
    // The whole plugin is off now, so the photo is the one without its edits.
    assert_eq!(render(&mut cache, &recipe, &plugins).unwrap(), input());
    assert_eq!(checkpoint(&cache), None);
}

#[test]
fn a_parameter_only_counts_as_unchanged_when_its_bits_are() {
    let plugins = fixture_set(&fixture_plugin());
    let mut cache = filled();
    render(&mut cache, &chain(0.0, 1.0), &plugins).unwrap();
    let mut recipe = chain(0.0, 1.0);
    let negative_zero = PluginParamValue::Number(-0.0);
    recipe.plugins[0]
        .params
        .insert("gain".to_owned(), negative_zero);
    render(&mut cache, &recipe, &plugins).unwrap();
    assert_eq!(checkpoint(&cache), None);
}
