//! Wrappers for the services the **Plugin host** offers (`interface host`).

use crate::bindings::rohditor::plugin::host;

pub use host::LogLevel;

/// Send a diagnostic message to the host log. Meant for rare events, such as a bundled asset
/// that does not parse, not for per-tile or per-pixel tracing: the host may truncate or
/// rate-limit messages.
pub fn log(level: LogLevel, message: &str) {
    host::log(level, message);
}

/// Read a file from the plugin's own folder, by a relative path with `/` separators (for
/// example `"luts/film.cube"`).
///
/// Needs `capabilities = ["bundle-read"]` in the manifest; without it every read returns an
/// error. Reads are size-capped (16 MiB by default), so parse an asset once and keep the result
/// (in a `std::sync::OnceLock`, say) rather than reading it again for every tile.
pub fn read_asset(name: &str) -> Result<Vec<u8>, String> {
    host::read_asset(name)
}
