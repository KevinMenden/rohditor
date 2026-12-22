//! Functions exposed to Dart.

use std::time::Instant;

/// The Rohditor version the Rust library was built from.
#[flutter_rust_bridge::frb(sync)]
pub fn version() -> String {
    env!("CARGO_PKG_VERSION").to_owned()
}

/// The demo image and how long Rust took to render it.
pub struct DemoImage {
    /// Tightly packed RGBA8 sRGB rows.
    pub rgba: Vec<u8>,
    /// Render time in microseconds, so Dart can tell it from the transfer time.
    pub render_micros: u32,
}

/// Render a synthetic gradient through a demo recipe.
///
/// Runs on a bridge worker thread, so Dart awaits it without blocking the UI.
pub fn render_demo(width: u32, height: u32) -> Result<DemoImage, String> {
    let started = Instant::now();
    let rgba =
        crate::demo::render(width as usize, height as usize).map_err(|error| error.to_string())?;
    Ok(DemoImage {
        rgba,
        render_micros: u32::try_from(started.elapsed().as_micros()).unwrap_or(u32::MAX),
    })
}
