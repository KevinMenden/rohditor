//! Copy of the built-in Saturation and Vibrance step (`PixelChain::apply` and
//! `color_saturation` in `crates/core/src/cpu/adjustments.rs`), written with the plugin SDK as a
//! plugin author would. `crates/core/src/plugin_parity_tests.rs` compares the two, so a change
//! to the built-in formula needs the same change here.

use rohditor_plugin_sdk::{Params, Rgb, Tile, export_plugin, luminance};

fn saturation(tile: &Tile, params: &Params) -> Result<Vec<f32>, String> {
    let saturation = params.number("saturation")?;
    let vibrance = params.number("vibrance")?;
    Ok(tile.map_core(|rgb, _, _| {
        let luminance = luminance(rgb);
        let amount = saturation * (1.0 + vibrance * (1.0 - color_saturation(rgb, luminance)));
        if (amount - 1.0).abs() > f32::EPSILON {
            rgb.map(|value| luminance + amount * (value - luminance))
        } else {
            rgb
        }
    }))
}

/// How colorful a pixel already is, from 0 (gray) to 1; vibrance acts less on colorful pixels.
fn color_saturation(rgb: Rgb, luminance: f32) -> f32 {
    let chroma = rgb
        .iter()
        .map(|value| (value - luminance).abs())
        .fold(0.0, f32::max);
    (chroma / luminance.abs().max(1.0e-6)).clamp(0.0, 1.0)
}

export_plugin!("saturation" => saturation);
