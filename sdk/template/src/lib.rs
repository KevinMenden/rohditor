//! Starter template for a Rohditor plugin: one adjustment that scales every pixel by
//! `2^stops`. Each `[[adjustment]]` in `rohditor-plugin.toml` gets a function here, listed in
//! `export_plugin!` under the same id.

use rohditor_plugin_sdk::{Params, Tile, export_plugin};

/// The `exposure` adjustment.
fn exposure(tile: &Tile, params: &Params) -> Result<Vec<f32>, String> {
    let gain = params.number("stops")?.exp2();
    Ok(tile.map_core(|rgb, _, _| rgb.map(|v| v * gain)))
}

export_plugin!("exposure" => exposure);
