//! Write Rohditor **Plugins** in Rust.
//!
//! A plugin is a `cdylib` crate built with `cargo build --target wasm32-wasip2 --release`. The
//! resulting `.wasm` component goes next to its **Plugin manifest** (`rohditor-plugin.toml`) as
//! `plugin.wasm`. The SDK wraps the WIT contract in `wit/rohditor-plugin.wit`; read
//! `wit/README.md` for what the host guarantees (pixel format, tile and halo geometry,
//! parameters, the sandbox).
//!
//! Each `[[adjustment]]` contribution in the manifest is a function from a padded [`Tile`] and
//! its [`Params`] to the core output pixels, and [`export_plugin!`] dispatches the host's calls to
//! them by contribution id:
//!
//! ```ignore
//! use rohditor_plugin_sdk::{Params, Tile, export_plugin};
//!
//! fn exposure(tile: &Tile, params: &Params) -> Result<Vec<f32>, String> {
//!     let gain = params.number("stops")?.exp2();
//!     Ok(tile.map_core(|rgb, _, _| rgb.map(|v| v * gain)))
//! }
//!
//! export_plugin!("exposure" => exposure);
//! ```
//!
//! Each `[[export]]` contribution is a function from the finished [`Image`], its [`Metadata`] and
//! its [`Params`] to the bytes of a file, listed in [`export_formats!`]. A plugin can use both
//! macros. The host writes the file; an error declines the photo without disabling the plugin.
//!
//! ```ignore
//! use rohditor_plugin_sdk::{Image, Metadata, Params, Samples, export_formats};
//!
//! fn ppm(image: &Image, _: &Metadata, _: &Params) -> Result<Vec<u8>, String> {
//!     let Samples::Rgb8(samples) = &image.samples else {
//!         return Err("only 8 bits".to_owned());
//!     };
//!     let mut file = format!("P6 {} {} 255\n", image.width, image.height).into_bytes();
//!     file.extend_from_slice(samples);
//!     Ok(file)
//! }
//!
//! export_formats!("ppm" => ppm);
//! ```
//!
//! Each `[[command]]` contribution is a function from a [`Photo`] (its settings, what the camera
//! recorded and a small copy of the picture) to the [`Change`]s to make, listed in
//! [`export_commands!`]. An error declines the photo without disabling the plugin.
//!
//! ```ignore
//! use rohditor_plugin_sdk::{Change, Photo, export_commands};
//!
//! fn brighten(photo: &Photo) -> Result<Vec<Change>, String> {
//!     let exposure = photo.setting("light.exposure").ok_or("no exposure setting")?;
//!     Ok(vec![Change::new("light.exposure", exposure.value + 0.5)])
//! }
//!
//! export_commands!("brighten" => brighten);
//! ```
//!
//! Plugins run without any system access: `std::time`, `std::fs`, `std::env`, `println!` and
//! `std::collections::HashMap` (its default hasher reads `wasi:random`) trap and disable the
//! plugin. Use `BTreeMap`, [`log`] and [`read_asset`] instead.

mod host;
mod params;
mod photo;
mod tile;

pub use host::{LogLevel, log, read_asset};
pub use params::Params;
pub use tile::{Rgb, luminance};

/// Bindings generated from the WIT contract (`world adjustment`). Plugin code uses the
/// re-exported types and [`export_plugin!`] rather than these directly.
#[doc(hidden)]
#[allow(clippy::too_many_arguments)] // generated code
pub mod bindings {
    wit_bindgen::generate!({
        path: "../../wit",
        world: "adjustment",
        pub_export_macro: true,
        export_macro_name: "__export_adjustment",
    });
}

/// Bindings of `world export-format`, sharing the types of [`bindings`].
#[doc(hidden)]
pub mod export_bindings {
    wit_bindgen::generate!({
        path: "../../wit",
        world: "export-format",
        pub_export_macro: true,
        export_macro_name: "__export_export_format",
        with: {
            "rohditor:plugin/types@0.1.0": crate::bindings::rohditor::plugin::types,
            "rohditor:plugin/host@0.1.0": crate::bindings::rohditor::plugin::host,
        },
    });
}

/// Bindings of `world command`, sharing the host interface of [`bindings`].
#[doc(hidden)]
pub mod command_bindings {
    wit_bindgen::generate!({
        path: "../../wit",
        world: "command",
        pub_export_macro: true,
        export_macro_name: "__export_command",
        with: {
            "rohditor:plugin/host@0.1.0": crate::bindings::rohditor::plugin::host,
        },
    });
}

pub use bindings::rohditor::plugin::types::{Param, ParamValue, Tile};
pub use command_bindings::rohditor::plugin::command_types::{Capture, Change, Photo, Setting};
pub use export_bindings::rohditor::plugin::export_types::{ColorSpace, Image, Metadata, Samples};

/// Export the plugin's `[[adjustment]]` contributions, each as `"id" => function`.
///
/// Every function has the signature
/// `fn(&Tile, &Params) -> Result<Vec<f32>, String>` and returns the core pixels of the tile
/// (`width * height * 3` samples). A call for an id that is not listed returns an error, which
/// the host reports as a plugin fault. Use the macro once per plugin crate.
#[macro_export]
macro_rules! export_plugin {
    ($($id:literal => $adjustment:path),+ $(,)?) => {
        struct RohditorPlugin;

        impl $crate::bindings::Guest for RohditorPlugin {
            fn process_tile(
                contribution: ::std::string::String,
                input: $crate::Tile,
                params: ::std::vec::Vec<$crate::Param>,
            ) -> ::std::result::Result<::std::vec::Vec<f32>, ::std::string::String> {
                let params = $crate::Params::new(&params);
                match contribution.as_str() {
                    $($id => $adjustment(&input, &params),)+
                    other => ::std::result::Result::Err(::std::format!(
                        "this plugin has no adjustment {other:?}"
                    )),
                }
            }
        }

        $crate::bindings::__export_adjustment!(RohditorPlugin with_types_in $crate::bindings);
    };
}

/// Export the plugin's `[[export]]` contributions, each as `"id" => function`.
///
/// Every function has the signature
/// `fn(&Image, &Metadata, &Params) -> Result<Vec<u8>, String>` and returns the complete file.
/// An error declines this photo: its export fails with the message and the plugin stays enabled.
/// Use the macro once per plugin crate, next to [`export_plugin!`] when it has adjustments too.
#[macro_export]
macro_rules! export_formats {
    ($($id:literal => $format:path),+ $(,)?) => {
        struct RohditorExportFormats;

        impl $crate::export_bindings::Guest for RohditorExportFormats {
            fn encode(
                contribution: ::std::string::String,
                input: $crate::Image,
                metadata: $crate::Metadata,
                params: ::std::vec::Vec<$crate::Param>,
            ) -> ::std::result::Result<::std::vec::Vec<u8>, ::std::string::String> {
                let params = $crate::Params::new(&params);
                match contribution.as_str() {
                    $($id => $format(&input, &metadata, &params),)+
                    other => ::std::result::Result::Err(::std::format!(
                        "this plugin has no export format {other:?}"
                    )),
                }
            }
        }

        $crate::export_bindings::__export_export_format!(
            RohditorExportFormats with_types_in $crate::export_bindings
        );
    };
}

/// Export the plugin's `[[command]]` contributions, each as `"id" => function`.
///
/// Every function has the signature `fn(&Photo) -> Result<Vec<Change>, String>` and returns the
/// settings to change; the others stay as they are. An error declines this photo: nothing changes,
/// the user sees the message and the plugin stays enabled. Use the macro once per plugin crate,
/// next to the macros of the other kinds it provides.
#[macro_export]
macro_rules! export_commands {
    ($($id:literal => $command:path),+ $(,)?) => {
        struct RohditorCommands;

        impl $crate::command_bindings::Guest for RohditorCommands {
            fn run(
                contribution: ::std::string::String,
                input: $crate::Photo,
            ) -> ::std::result::Result<::std::vec::Vec<$crate::Change>, ::std::string::String> {
                match contribution.as_str() {
                    $($id => $command(&input),)+
                    other => ::std::result::Result::Err(::std::format!(
                        "this plugin has no command {other:?}"
                    )),
                }
            }
        }

        $crate::command_bindings::__export_command!(
            RohditorCommands with_types_in $crate::command_bindings
        );
    };
}
