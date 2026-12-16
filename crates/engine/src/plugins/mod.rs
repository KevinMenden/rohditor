//! Installed **Plugins**: discovery in the plugins directory, the user's enable/disable choice
//! from [`AppSettings`], and each plugin's status for a settings UI.
//!
//! A plugin is a folder `<plugins_dir>/<id>/` holding its **Plugin manifest**
//! (`rohditor-plugin.toml`) and its component (`plugin.wasm`); the folder name must be the
//! manifest's `id`. The app passes both directories in; this module never chooses them.
//! Nothing here is fatal: a folder that is not a usable plugin is listed with the reason, and
//! startup carries on. A recipe's plugin adjustments are checked against the installed plugins
//! by [`PluginRegistry::check_recipe`].

use std::path::{Path, PathBuf};
use std::sync::Arc;

use rohditor_plugin::{LoadError, Manifest, Plugin, PluginHost};
use tracing::warn;

use crate::settings::AppSettings;

mod recipe_check;

pub use recipe_check::PluginEditWarning;

/// Where a listed plugin stands.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PluginStatus {
    /// Loaded and on.
    Enabled,
    /// Turned off by the user. Its component is not compiled until it is turned on.
    Disabled,
    /// It could not be read, validated or compiled; the message says why.
    LoadError(String),
    /// It faulted while running and is off until Rohditor restarts; the message says why.
    RuntimeDisabled(String),
}

/// How far loading one plugin got.
enum LoadState {
    /// Disabled at discovery, so only its manifest was read.
    NotYet,
    Ready(Arc<Plugin>),
    Failed(String),
}

/// One folder of the plugins directory.
pub struct InstalledPlugin {
    /// The folder name, which is the plugin's id once its manifest is valid.
    pub id: String,
    pub dir: PathBuf,
    manifest: Option<Manifest>,
    enabled: bool,
    loaded: LoadState,
}

impl InstalledPlugin {
    /// The validated manifest; `None` when it is missing or invalid (see [`Self::status`]).
    #[must_use]
    pub fn manifest(&self) -> Option<&Manifest> {
        self.manifest.as_ref()
    }

    /// Whether the user left it on (it may still have failed to load).
    #[must_use]
    pub const fn is_enabled(&self) -> bool {
        self.enabled
    }

    #[must_use]
    pub fn status(&self) -> PluginStatus {
        match &self.loaded {
            LoadState::Failed(reason) => PluginStatus::LoadError(reason.clone()),
            _ if !self.enabled => PluginStatus::Disabled,
            LoadState::Ready(plugin) => plugin.fault().map_or(PluginStatus::Enabled, |fault| {
                PluginStatus::RuntimeDisabled(fault.to_string())
            }),
            // `apply` loads every enabled plugin, so this is not reached.
            LoadState::NotYet => PluginStatus::Disabled,
        }
    }

    /// The loaded plugin, when it is enabled and has not faulted.
    #[must_use]
    pub fn enabled_plugin(&self) -> Option<&Arc<Plugin>> {
        match &self.loaded {
            LoadState::Ready(plugin) if self.enabled && plugin.fault().is_none() => Some(plugin),
            _ => None,
        }
    }
}

/// The installed plugins and the host that runs them.
#[derive(Default)]
pub struct PluginRegistry {
    /// `None` when the app has no data directory.
    dir: Option<PathBuf>,
    /// Started only when there is a plugin folder; `Err` says why it could not start.
    host: Option<Result<PluginHost, String>>,
    plugins: Vec<InstalledPlugin>,
}

impl PluginRegistry {
    /// Find the plugins in `plugins_dir` and load the ones `settings` leaves enabled. Compiled
    /// components are cached in `cache_dir`, when there is one. A missing `plugins_dir` means
    /// no plugins.
    #[must_use]
    pub fn discover(
        plugins_dir: Option<&Path>,
        cache_dir: Option<&Path>,
        settings: &AppSettings,
    ) -> Self {
        let folders = plugins_dir.map(plugin_folders).unwrap_or_default();
        let host = (!folders.is_empty()).then(|| {
            PluginHost::new(cache_dir).map_err(|error| {
                warn!("plugins cannot run: {error}");
                error.to_string()
            })
        });
        let plugins = folders
            .into_iter()
            .map(|(id, dir)| {
                let (manifest, loaded) = match read_manifest(&id, &dir) {
                    Ok(manifest) => (Some(manifest), LoadState::NotYet),
                    Err(reason) => (None, LoadState::Failed(reason)),
                };
                InstalledPlugin {
                    id,
                    dir,
                    manifest,
                    enabled: false,
                    loaded,
                }
            })
            .collect();
        let mut registry = Self {
            dir: plugins_dir.map(Path::to_owned),
            host,
            plugins,
        };
        registry.apply(settings);
        registry
    }

    /// Follow the enable/disable choices in `settings`, loading plugins that were turned on.
    pub fn apply(&mut self, settings: &AppSettings) {
        for plugin in &mut self.plugins {
            plugin.enabled = settings.plugin_enabled(&plugin.id);
            if plugin.enabled && matches!(plugin.loaded, LoadState::NotYet) {
                plugin.loaded = match &self.host {
                    Some(Ok(host)) => match host.load(&plugin.dir) {
                        Ok(loaded) => LoadState::Ready(Arc::new(loaded)),
                        Err(error) => LoadState::Failed(load_failure(&plugin.id, &error)),
                    },
                    Some(Err(reason)) => LoadState::Failed(reason.clone()),
                    None => LoadState::Failed("the plugin host did not start".to_owned()),
                };
            }
        }
    }

    /// Where plugins are installed; `None` when the app has no data directory.
    #[must_use]
    pub fn dir(&self) -> Option<&Path> {
        self.dir.as_deref()
    }

    /// Every folder of the plugins directory, by id.
    #[must_use]
    pub fn plugins(&self) -> &[InstalledPlugin] {
        &self.plugins
    }

    /// The listed plugin `id`.
    #[must_use]
    pub fn get(&self, id: &str) -> Option<&InstalledPlugin> {
        self.plugins.iter().find(|plugin| plugin.id == id)
    }
}

/// The plugin folders in `dir`, by name. Files and hidden folders are skipped, and so are
/// folder names that are not UTF-8 (a plugin id is ASCII).
fn plugin_folders(dir: &Path) -> Vec<(String, PathBuf)> {
    let entries = match std::fs::read_dir(dir) {
        Ok(entries) => entries,
        Err(error) => {
            if error.kind() != std::io::ErrorKind::NotFound {
                warn!(
                    "the plugins folder {} cannot be read: {error}",
                    dir.display()
                );
            }
            return Vec::new();
        }
    };
    let mut folders: Vec<(String, PathBuf)> = entries
        .filter_map(Result::ok)
        .filter(|entry| entry.path().is_dir())
        .filter_map(|entry| Some((entry.file_name().into_string().ok()?, entry.path())))
        .filter(|(name, _)| !name.starts_with('.'))
        .collect();
    folders.sort();
    folders
}

/// The manifest of the plugin folder `id`, which must declare that id.
fn read_manifest(id: &str, dir: &Path) -> Result<Manifest, String> {
    let manifest = Manifest::read(dir).map_err(|error| load_failure(id, &error))?;
    if manifest.id != id {
        let reason = format!(
            "the folder is named {id:?} but the plugin's id is {:?}; rename the folder to its id",
            manifest.id
        );
        warn!("plugin {id} not loaded: {reason}");
        return Err(reason);
    }
    Ok(manifest)
}

fn load_failure(id: &str, error: &LoadError) -> String {
    warn!("plugin {id} not loaded: {error}");
    error.to_string()
}

#[cfg(test)]
mod tests;
