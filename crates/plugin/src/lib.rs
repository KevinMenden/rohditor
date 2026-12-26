//! The **Plugin host**: loads, validates and runs **Plugins** (sandboxed `wasm32-wasip2`
//! WebAssembly components) with Wasmtime. See `docs/decisions/0001-plugin-architecture.md` and
//! the WIT contract in `wit/`.
//!
//! - [`Manifest`]: parsing and validation of `rohditor-plugin.toml`.
//! - [`PluginHost`]: the shared engine and the optional disk compilation cache.
//! - [`Plugin`]: one loaded plugin. [`Plugin::run`] splits a **Working space** frame into
//!   padded tiles, runs them in parallel on a pool of instances under time and memory limits,
//!   and disables the plugin for the session when it faults.
//!   [`Plugin::encode`] turns a finished photo into the bytes of an export format's file, and [`Plugin::run_command`] looks at a photo and says which of its settings to
//!   change.
//!
//! This is a building-block crate: it knows nothing about recipes, the default pipeline, the
//! app runtime or a UI, and the caller passes every directory in.

#![cfg_attr(test, allow(clippy::unwrap_used))]

mod asset;
mod bindings;
mod command;
mod error;
mod export;
mod host;
mod manifest;
mod param;
mod plugin;
mod snapshot;
mod store;
mod tiles;

use std::fmt;
use std::path::Path;
use std::sync::Arc;

/// Immutable bundle files and the owner that keeps them alive for queued work.
#[derive(Clone)]
pub enum PluginBundle {
    Snapshot(Arc<BundleSnapshot>),
    Runtime(Arc<Plugin>),
}

impl PluginBundle {
    pub fn path(&self) -> &Path {
        match self {
            Self::Snapshot(snapshot) => snapshot.path(),
            Self::Runtime(plugin) => plugin.bundle_dir(),
        }
    }
}

impl fmt::Debug for PluginBundle {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_tuple("PluginBundle")
            .field(&self.path())
            .finish()
    }
}

pub use asset::{DEFAULT_MAX_ASSET_BYTES, read_asset, resolve_bundle_path};
pub use command::{CaptureInfo, CommandPhoto, ParameterState, SettingChange};
pub use error::{HostError, LoadError, PluginFault, RunError};
pub use export::{ExportInput, ExportSamples};
pub use host::PluginHost;
pub use manifest::{
    AdjustmentContribution, ApiVersion, Capability, ChoiceSpec, CommandContribution,
    ExportContribution, MANIFEST_FILE, MAX_MANIFEST_BYTES, MAX_TILE_MARGIN, Manifest,
    ManifestError, ModelContribution, ParamKind, ParamSpec, PluginStage, PresetContribution,
    SampleDepth, SliderSpec, ToggleSpec,
};
pub use param::{ParamError, ParamValue, resolve_params};
pub use plugin::{COMPONENT_FILE, MAX_COMPONENT_BYTES, Plugin, RunOptions};
pub use snapshot::{BundleSnapshot, fingerprint_bundle, snapshot as snapshot_bundle};
pub use store::{DEFAULT_CALL_TIMEOUT, DEFAULT_MEMORY_BYTES, Limits};
pub use tiles::DEFAULT_TILE_SIZE;
