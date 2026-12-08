//! Tests for edge refinement of mask layers in the adjustment stage.
//!
//! The recipes use neutral rendering, so a layer with `exposure_ev = 1` multiplies a pixel by
//! `2^alpha`: the alpha the stage used can be read back as `log2(out / in)`.

use std::sync::Arc;

use rohditor_edit::{
    EdgeRefinement, EditRecipe, LocalSettings, LuminanceRange, MaskComponent, MaskLayer, MaskMode,
    MaskShape,
};
use rohditor_image::{LinearRgbImage, LinearRgbSpace, Orientation};

use super::local_stage::LocalStage;
use super::local_tests::{layer, linear, neutral_recipe};
use super::mask_overlay::{
    MaskAlphaImage, render_mask_overlay_from_image, render_mask_overlay_preview,
};
use super::refined_masks::{RefineSource, RefinedMaskCache};
use super::stages::adjustments::apply_adjustments;
use crate::CancellationToken;

const WIDTH: usize = 41;
const HEIGHT: usize = 17;
/// First bright column of the test photo.
const EDGE: usize = 21;

/// A dark left part and a bright right part with a hard edge between them.
fn edge_image() -> LinearRgbImage<f32> {
    let data = (0..HEIGHT * WIDTH)
        .flat_map(|index| [if index % WIDTH < EDGE { 0.1 } else { 0.5 }; 3])
        .collect();
    LinearRgbImage::new(WIDTH, HEIGHT, WIDTH * 3, LinearRgbSpace::Rec2020D65, data)
        .expect("valid test image")
}

fn flat_image() -> LinearRgbImage<f32> {
    let mut image = edge_image();
    image.data_mut().fill(0.3);
    image
}

fn exposure() -> LocalSettings {
    LocalSettings {
        exposure_ev: 1.0,
        ..LocalSettings::default()
    }
}

/// A layer whose soft gradient crosses the photo's edge, refined at `strength`.
fn refined_layer(strength: f32) -> MaskLayer {
    let mut layer = layer(0, linear(0.25, 0.85), exposure());
    layer.refine = EdgeRefinement {
        radius: 0.05,
        strength,
    };
    layer
}

fn recipe_with(layer: MaskLayer) -> EditRecipe {
    let mut recipe = neutral_recipe();
    recipe.local.layers = vec![layer];
    recipe
}

/// The alpha the stage used at every pixel of row 8.
fn alphas(image: &LinearRgbImage<f32>, recipe: &EditRecipe) -> Vec<f32> {
    let mut out = image.clone();
    apply_adjustments(&mut out, recipe).expect("renders");
    let row = 8 * WIDTH * 3;
    (0..WIDTH)
        .map(|x| (out.data()[row + x * 3] / image.data()[row + x * 3]).log2())
        .collect()
}

#[test]
fn a_soft_mask_steepens_into_the_photos_edge() {
    let image = edge_image();
    let step = |alphas: &[f32]| alphas[EDGE] - alphas[EDGE - 1];
    let plain = alphas(&image, &recipe_with(refined_layer(0.0)));
    let refined = alphas(&image, &recipe_with(refined_layer(1.0)));
    // The mask falls from 1 to 0 over 25 pixels; at the edge it now falls over 2.5 times as fast
    // (the window is only two pixels wide here).
    assert!(step(&plain) > -0.07, "{}", step(&plain));
    assert!(step(&refined) < 2.0 * step(&plain), "{}", step(&refined));
    // Away from the edge it is the mask it was.
    for x in [0, 1, WIDTH - 2, WIDTH - 1] {
        assert!((refined[x] - plain[x]).abs() < 1e-3, "x = {x}");
    }
}

#[test]
fn a_flat_image_leaves_the_mask_unchanged() {
    let image = flat_image();
    let plain = alphas(&image, &recipe_with(refined_layer(0.0)));
    let refined = alphas(&image, &recipe_with(refined_layer(1.0)));
    for (refined, plain) in refined.iter().zip(&plain) {
        assert!((refined - plain).abs() < 1e-3);
    }
}

#[test]
fn refinement_applies_to_the_layer_opacity_afterwards() {
    let image = edge_image();
    let mut half = refined_layer(1.0);
    half.opacity = 0.5;
    let full = alphas(&image, &recipe_with(refined_layer(1.0)));
    let half = alphas(&image, &recipe_with(half));
    // The stage's exposure is `2^(alpha * ev)`, so the stops read back are linear in alpha.
    for (half, full) in half.iter().zip(&full) {
        assert!((half - 0.5 * full).abs() < 1e-3);
    }
}

fn prepare(
    recipe: &EditRecipe,
    image: &LinearRgbImage<f32>,
    cache: &RefinedMaskCache,
) -> Option<LocalStage> {
    let cancellation = CancellationToken::new();
    let source = RefineSource::new(image, recipe, cache, &cancellation);
    let stage = LocalStage::prepare(recipe, WIDTH, HEIGHT, &|_| None, Some(&source)).expect("ok");
    source.finish();
    stage
}

fn cached_planes(cache: &RefinedMaskCache) -> Vec<Arc<[f32]>> {
    cache.planes()
}

#[test]
fn the_plane_is_cached_until_the_mask_or_its_refinement_changes() {
    let image = edge_image();
    let cache = RefinedMaskCache::default();
    let mut recipe = recipe_with(refined_layer(1.0));
    prepare(&recipe, &image, &cache);
    let first = cached_planes(&cache);
    assert_eq!(first.len(), 1);

    // Opacity, the sliders and another layer's settings leave the plane alone.
    recipe.local.layers[0].opacity = 0.4;
    recipe.local.layers[0].settings.exposure_ev = -0.5;
    recipe.light.exposure_ev = 0.3;
    prepare(&recipe, &image, &cache);
    let again = cached_planes(&cache);
    assert_eq!(again.len(), 1);
    assert!(Arc::ptr_eq(&first[0], &again[0]));
    assert_eq!(cache.bytes(), WIDTH * HEIGHT * 4);

    // A new radius is another plane, and the old one is dropped.
    recipe.local.layers[0].refine.radius = 0.03;
    prepare(&recipe, &image, &cache);
    let changed = cached_planes(&cache);
    assert_eq!(changed.len(), 1);
    assert!(!Arc::ptr_eq(&first[0], &changed[0]));

    // Turning refinement off, or removing the layer, empties the cache.
    recipe.local.layers[0].refine.strength = 0.0;
    prepare(&recipe, &image, &cache);
    assert!(cached_planes(&cache).is_empty());
}

#[test]
fn a_layer_that_reads_the_image_is_refined_but_not_cached() {
    let image = edge_image();
    let cache = RefinedMaskCache::default();
    let mut layer = refined_layer(1.0);
    layer.components.push(MaskComponent {
        mode: MaskMode::Intersect,
        invert: false,
        shape: MaskShape::Luminance(LuminanceRange::default()),
    });
    let recipe = recipe_with(layer);
    assert!(prepare(&recipe, &image, &cache).is_some());
    assert!(cached_planes(&cache).is_empty());
    // Same result as through the public stage, which has no cache at all.
    assert!(alphas(&image, &recipe).iter().all(|a| a.is_finite()));
}

#[test]
fn refinement_without_an_image_is_an_error_not_a_silent_skip() {
    let recipe = recipe_with(refined_layer(1.0));
    let error =
        LocalStage::prepare(&recipe, WIDTH, HEIGHT, &|_| None, None).expect_err("needs the image");
    assert!(error.to_string().contains("edge refinement"), "{error}");
    // An unrefined layer needs nothing.
    let plain = recipe_with(refined_layer(0.0));
    assert!(LocalStage::prepare(&plain, WIDTH, HEIGHT, &|_| None, None).is_ok());
}

/// The overlay of the test layer measured on `image`, through `cache`.
fn overlay(
    image: &LinearRgbImage<f32>,
    recipe: &EditRecipe,
    cache: &RefinedMaskCache,
) -> MaskAlphaImage {
    render_mask_overlay_from_image(
        image,
        Orientation::Normal,
        recipe,
        0,
        cache,
        &CancellationToken::new(),
    )
    .expect("renders")
    .expect("the layer exists")
}

#[test]
fn the_overlay_shows_the_refined_mask_the_stage_uses() {
    let image = edge_image();
    let recipe = recipe_with(refined_layer(1.0));
    let shown = overlay(&image, &recipe, &RefinedMaskCache::default());
    let row = &shown.data()[8 * WIDTH..9 * WIDTH];
    for (x, (shown, used)) in row.iter().zip(alphas(&image, &recipe)).enumerate() {
        let used = (used.clamp(0.0, 1.0) * 255.0).round() as u8;
        assert!(shown.abs_diff(used) <= 1, "x = {x}: {shown} vs {used}");
    }
    // Not the unrefined shape: the edge is steeper.
    let plain = overlay(
        &image,
        &recipe_with(refined_layer(0.0)),
        &RefinedMaskCache::default(),
    );
    let step = |row: &[u8]| i32::from(row[EDGE - 1]) - i32::from(row[EDGE]);
    let plain_row = &plain.data()[8 * WIDTH..9 * WIDTH];
    assert!(step(row) > 2 * step(plain_row), "{row:?} vs {plain_row:?}");

    // A disabled layer shows its refined shape too, at full strength.
    let mut hidden = recipe.clone();
    hidden.local.layers[0].enabled = false;
    hidden.local.layers[0].opacity = 0.3;
    assert_eq!(
        overlay(&image, &hidden, &RefinedMaskCache::default()),
        shown
    );
}

#[test]
fn the_overlay_and_the_render_share_one_cached_plane() {
    let image = edge_image();
    let recipe = recipe_with(refined_layer(1.0));

    // The overlay reuses the plane a render cached, and leaves it there.
    let cache = RefinedMaskCache::default();
    prepare(&recipe, &image, &cache);
    let rendered = cached_planes(&cache);
    let shown = overlay(&image, &recipe, &cache);
    let after = cached_planes(&cache);
    assert_eq!(after.len(), 1);
    assert!(Arc::ptr_eq(&rendered[0], &after[0]));

    // An overlay first caches the plane for the next render, with the same result.
    let cache = RefinedMaskCache::default();
    assert_eq!(overlay(&image, &recipe, &cache), shown);
    let measured = cached_planes(&cache);
    assert_eq!(measured.len(), 1);
    prepare(&recipe, &image, &cache);
    assert!(Arc::ptr_eq(&measured[0], &cached_planes(&cache)[0]));
}

#[test]
fn a_refined_overlay_needs_the_image() {
    let recipe = recipe_with(refined_layer(1.0));
    let error = render_mask_overlay_preview(&recipe, 0, (WIDTH, HEIGHT), Orientation::Normal, 20)
        .expect_err("needs the image");
    assert!(error.to_string().contains("edge refinement"), "{error}");
}
