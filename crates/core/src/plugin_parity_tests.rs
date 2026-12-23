//! Qualifies the **Plugin stage** against the **CPU reference**: a plugin that copies the
//! built-in Saturation and Vibrance must give the pixels the built-in gives.
//!
//! With HSL, black and white mode and color grading neutral, Saturation and Vibrance are the last
//! step before the plugin stage, so the built-in and the copy see the same input. The plugin is
//! `saturation-guest` in `crates/plugin/tests/fixtures` (rebuilt by `build.sh` there).

#![allow(clippy::unwrap_used)]

use std::path::Path;

use rohditor_edit::RenderingProfileSelection;
use rohditor_image::LinearRgbSpace;
use rohditor_plugin::{Limits, PluginHost};

use super::*;
use crate::cpu::{Rendition, apply_adjustments_with_local};
use crate::loaded_assets::LoadedAssets;

/// How far a plugin sample may be from the CPU reference: this much for reference values up to 1,
/// and this fraction of the value above. It allows only for float rounding.
const TOLERANCE: f32 = 1.0e-6;

/// Tile edge of the runs, small so the frames below cross several tile borders.
const TILE_SIZE: u32 = 5;

/// Width, height and row stride in samples of the test frames.
const FRAMES: [(usize, usize, usize); 5] = [
    // Cut-off tiles at the right and bottom, and padding after each row.
    (13, 7, 50),
    // Exactly one tile, and exactly two by one.
    (5, 5, 15),
    (10, 5, 30),
    // Edge tiles one pixel wide, and one pixel high.
    (6, 11, 18),
    // Smaller than a tile.
    (1, 3, 3),
];

/// Saturation and Vibrance, the ends of both sliders included.
const SETTINGS: [(f32, f32); 6] = [
    (0.0, 0.0),
    (2.0, 0.0),
    (1.0, 1.0),
    (1.0, -1.0),
    (0.65, 0.4),
    (1.7, -0.35),
];

/// Pixels where the formula or the working range is special. `frame` repeats them, scaled.
const PIXELS: [[f32; 3]; 11] = [
    [0.42, 0.18, 0.07],
    [0.05, 0.31, 0.66],
    // Black and a neutral gray.
    [0.0, 0.0, 0.0],
    [0.18, 0.18, 0.18],
    // Outside the gamut: one negative channel, two, and all three (strongly and weakly colored).
    [0.9, 0.2, -0.15],
    [-0.08, 0.35, -0.02],
    [-0.3, -0.1, -0.02],
    [-0.3, -0.2, -0.25],
    // HDR, with and without a negative channel.
    [6.5, 2.25, 1.1],
    [-0.4, 3.0, 12.0],
    // Luminance close to zero although the channels are not.
    [0.678, -0.2627, 0.0],
];

/// A frame of [`PIXELS`], each repeat a little brighter, so that no two pixels but black are
/// equal and a misplaced tile, row or channel shows.
fn frame((width, height, stride): (usize, usize, usize)) -> LinearRgbImage<f32> {
    let mut data = vec![-9.0; stride * height];
    for y in 0..height {
        for x in 0..width {
            let index = y * width + x;
            let scale = 1.0 + index as f32 * 0.013;
            let pixel = PIXELS[index % PIXELS.len()].map(|value| value * scale);
            data[y * stride + x * 3..][..3].copy_from_slice(&pixel);
        }
    }
    LinearRgbImage::new(width, height, stride, LinearRgbSpace::Rec2020D65, data).unwrap()
}

fn saturation_plugin() -> Arc<Plugin> {
    let dir =
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../plugin/tests/fixtures/saturation-plugin");
    Arc::new(PluginHost::new(None).unwrap().load(&dir).unwrap())
}

/// `recipe` with the built-in Saturation and Vibrance set.
fn with_built_in(recipe: &EditRecipe, saturation: f32, vibrance: f32) -> EditRecipe {
    let mut recipe = recipe.clone();
    recipe.color.saturation = saturation;
    recipe.color.vibrance = vibrance;
    recipe
}

/// `recipe` with the plugin's copy of them instead.
fn with_plugin_edit(recipe: &EditRecipe, saturation: f32, vibrance: f32) -> EditRecipe {
    let mut recipe = recipe.clone();
    recipe.plugins.push(PluginEdit {
        instance_id: "copy".to_owned(),
        plugin_id: "test.saturation".to_owned(),
        contribution: "saturation".to_owned(),
        plugin_version: "0.1.0".to_owned(),
        enabled: true,
        params: BTreeMap::from([
            (
                "saturation".to_owned(),
                PluginParamValue::Number(saturation),
            ),
            ("vibrance".to_owned(), PluginParamValue::Number(vibrance)),
        ]),
    });
    recipe
}

/// The adjustment stage of the CPU reference, plugin stage included.
fn adjusted(
    image: &LinearRgbImage<f32>,
    recipe: &EditRecipe,
    plugins: &PluginSet,
) -> LinearRgbImage<f32> {
    let assets = LoadedAssets {
        plugins: plugins.clone(),
        ..LoadedAssets::default()
    };
    let mut image = image.clone();
    apply_adjustments_with_local(
        &mut image,
        recipe,
        None,
        Rendition::Sdr,
        &assets,
        &CancellationToken::new(),
    )
    .unwrap();
    image
}

#[test]
fn a_plugin_copy_of_saturation_matches_the_cpu_reference() {
    // Neutral rendering hands the stage the frame as it is, negative and HDR values included.
    let mut recipe = EditRecipe::default();
    recipe.rendering.profile = RenderingProfileSelection::NEUTRAL;
    let plugin = saturation_plugin();
    let plugins = PluginSet::default()
        .with_plugin(Arc::clone(&plugin))
        .with_options(RunOptions {
            threads: 2,
            tile_size: TILE_SIZE,
            limits: Limits::default(),
        });
    for size in FRAMES {
        let input = frame(size);
        let untouched = adjusted(&input, &recipe, &plugins);
        for (saturation, vibrance) in SETTINGS {
            let case = format!("frame {size:?}, saturation {saturation}, vibrance {vibrance}");
            let reference = adjusted(
                &input,
                &with_built_in(&recipe, saturation, vibrance),
                &plugins,
            );
            // A comparison of two frames that nothing changed would prove nothing.
            assert_ne!(reference, untouched, "{case}: the built-in did nothing");
            let actual = adjusted(
                &input,
                &with_plugin_edit(&recipe, saturation, vibrance),
                &plugins,
            );
            assert!(plugin.fault().is_none(), "{case}: {:?}", plugin.fault());
            // Row padding included: neither may touch it.
            for (index, (actual, expected)) in
                actual.data().iter().zip(reference.data()).enumerate()
            {
                assert!(
                    (actual - expected).abs() <= TOLERANCE * expected.abs().max(1.0),
                    "{case}, row {}, sample {}: plugin {actual}, CPU reference {expected}",
                    index / size.2,
                    index % size.2,
                );
            }
        }
    }
}
