//! The **Plugin host**: one Wasmtime engine shared by every loaded plugin, with the optional
//! disk compilation cache.

use std::path::Path;

use wasmtime::{Cache, CacheConfig, Config, Engine};

use crate::error::{HostError, LoadError};
use crate::plugin::Plugin;

/// Loads plugins and owns the Wasmtime engine they run on.
pub struct PluginHost {
    engine: Engine,
    cache: Option<Cache>,
}

impl PluginHost {
    /// Start a host. With `cache_dir`, compiled components are cached in its `wasmtime`
    /// subdirectory (keyed by the component bytes and compiler settings), separate from bundle
    /// snapshots, so a plugin compiles once rather than at every start. The app chooses the root;
    /// this crate never does.
    pub fn new(cache_dir: Option<&Path>) -> Result<Self, HostError> {
        let mut config = Config::new();
        config.wasm_component_model(true);
        // Timeouts and cancellation interrupt running Wasm through epochs; no fuel metering.
        config.epoch_interruption(true);
        // Wasmtime may garbage-collect unfamiliar files in its cache root. Keep that root
        // separate from the immutable bundle snapshots and extracted model packs beside it.
        let cache = cache_dir
            .map(|directory| compile_cache(&directory.join("wasmtime")))
            .transpose()?;
        config.cache(cache.clone());
        let engine = Engine::new(&config).map_err(|error| HostError(format!("{error:#}")))?;
        Ok(Self { engine, cache })
    }

    /// Load the plugin in `bundle_dir`: its manifest and its compiled component.
    pub fn load(&self, bundle_dir: &Path) -> Result<Plugin, LoadError> {
        Plugin::load(&self.engine, bundle_dir)
    }

    /// Load a long-lived runtime from an immutable bundle snapshot. Asset reads through this
    /// plugin cannot be changed by a later update or removal of `bundle_dir`.
    pub fn load_snapshot(
        &self,
        bundle_dir: &Path,
        cache_dir: Option<&Path>,
    ) -> Result<Plugin, LoadError> {
        Plugin::load_snapshot(&self.engine, bundle_dir, cache_dir)
    }

    /// How often a component was found in the compilation cache so far (diagnostics).
    #[must_use]
    pub fn compile_cache_hits(&self) -> usize {
        self.cache.as_ref().map_or(0, Cache::cache_hits)
    }
}

fn compile_cache(dir: &Path) -> Result<Cache, HostError> {
    // Wasmtime wants an absolute cache directory.
    let dir = std::path::absolute(dir)
        .map_err(|error| HostError(format!("cache directory {}: {error}", dir.display())))?;
    let mut config = CacheConfig::new();
    config.with_directory(dir);
    Cache::new(config).map_err(|error| HostError(format!("compilation cache: {error:#}")))
}
