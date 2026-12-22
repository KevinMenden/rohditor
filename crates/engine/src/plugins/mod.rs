//! Installed **Plugins**: discovery in the plugins directory, the user's enable/disable choice
//! from [`AppSettings`], and each plugin's status for a settings UI.
//!
//! A plugin is a folder `<plugins_dir>/<id>/` holding its **Plugin manifest**
//! (`rohditor-plugin.toml`) and, for code contributions, its component (`plugin.wasm`);
//! the folder name must be the manifest's `id`. Data-only model and preset packs need no
//! component.
//! The app passes both directories in; this module never chooses them.
//! Nothing here is fatal: a folder that is not a usable plugin is listed with the reason, and
//! startup carries on. A recipe's plugin adjustments are checked against the installed plugins
//! by [`PluginRegistry::check_recipe`].

use std::path::{Path, PathBuf};
use std::sync::Arc;

use rohditor_plugin::{LoadError, Manifest, Plugin, PluginHost};
use tracing::warn;

use crate::models::plugin_packs::{self, RegisteredModels};
use crate::models::{ModelListing, PluginModels};
use crate::presets::{self, PackListing};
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
    /// Enabled, with only data contributions (model packs): there is no component to load.
    DataOnly,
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
    models: Option<ModelListing>,
    presets: Option<PackListing>,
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
            LoadState::DataOnly => PluginStatus::Enabled,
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
    /// Started only when a plugin has code contributions; `Err` says why it could not start.
    host: Option<Result<PluginHost, String>>,
    plugins: Vec<InstalledPlugin>,
    cache_dir: Option<PathBuf>,
    models: PluginModels,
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
        let plugins: Vec<_> = folders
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
                    models: None,
                    presets: None,
                }
            })
            .collect();
        let host = plugins
            .iter()
            .any(|plugin| {
                plugin
                    .manifest
                    .as_ref()
                    .is_some_and(|manifest| !manifest.adjustments.is_empty())
            })
            .then(|| {
                PluginHost::new(cache_dir).map_err(|error| {
                    warn!("plugins cannot run: {error}");
                    error.to_string()
                })
            });
        let mut registry = Self {
            dir: plugins_dir.map(Path::to_owned),
            host,
            plugins,
            cache_dir: cache_dir.map(Path::to_owned),
            models: PluginModels::default(),
        };
        registry.apply(settings);
        registry
    }

    /// Follow the enable/disable choices in `settings`, loading plugins that were turned on.
    pub fn apply(&mut self, settings: &AppSettings) {
        let mut models = Vec::new();
        for plugin in &mut self.plugins {
            plugin.enabled = settings.plugin_enabled(&plugin.id);
            if !plugin.enabled {
                // Revalidate on the next enable; files may have been replaced while off.
                plugin.models = None;
                plugin.presets = None;
            }
            if plugin.enabled && matches!(plugin.loaded, LoadState::NotYet) {
                plugin.loaded = load(self.host.as_ref(), plugin);
            }
            if plugin.status() == PluginStatus::Enabled {
                // Registered once per enable, so a toggle does not re-read the model packs.
                let listing = plugin.models.get_or_insert_with(|| {
                    plugin
                        .manifest
                        .as_ref()
                        .map(|manifest| {
                            plugin_packs::register(manifest, &plugin.dir, self.cache_dir.as_deref())
                        })
                        .unwrap_or_default()
                });
                plugin.presets.get_or_insert_with(|| {
                    plugin
                        .manifest
                        .as_ref()
                        .map(|manifest| presets::register_pack(manifest, &plugin.dir))
                        .unwrap_or_default()
                });
                models.push(RegisteredModels {
                    directory: plugin.dir.clone(),
                    runtime: match &plugin.loaded {
                        LoadState::Ready(runtime) => Some(Arc::clone(runtime)),
                        _ => None,
                    },
                    listing: listing.clone(),
                });
            }
        }
        self.models.replace(models);
    }

    /// Live read-only model contributions for a host model registry or mask worker.
    #[must_use]
    pub fn models(&self) -> PluginModels {
        self.models.clone()
    }

    /// The presets and style skills of every enabled plugin's preset packs, read-only, in plugin id order. A
    /// disabled or faulted plugin contributes none; photos that already took one of its
    /// presets keep the edits, since applying a preset copies values into the recipe.
    #[must_use]
    pub fn preset_packs(&self) -> PackListing {
        let mut all = PackListing::default();
        for plugin in &self.plugins {
            if let (PluginStatus::Enabled, Some(listing)) = (plugin.status(), &plugin.presets) {
                all.presets.extend(listing.presets.iter().cloned());
                all.styles.extend(listing.styles.iter().cloned());
                all.warnings.extend(listing.warnings.iter().cloned());
            }
        }
        all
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

/// Load an enabled plugin's component; one with only data contributions has none to load.
fn load(host: Option<&Result<PluginHost, String>>, plugin: &InstalledPlugin) -> LoadState {
    if plugin
        .manifest
        .as_ref()
        .is_some_and(|manifest| manifest.adjustments.is_empty())
    {
        return LoadState::DataOnly;
    }
    match host {
        Some(Ok(host)) => match host.load(&plugin.dir) {
            Ok(loaded) => LoadState::Ready(Arc::new(loaded)),
            Err(error) => LoadState::Failed(load_failure(&plugin.id, &error)),
        },
        Some(Err(reason)) => LoadState::Failed(reason.clone()),
        None => LoadState::Failed("the plugin host did not start".to_owned()),
    }
}

fn load_failure(id: &str, error: &LoadError) -> String {
    warn!("plugin {id} not loaded: {error}");
    error.to_string()
}

#[cfg(test)]
mod preset_pack_tests;
#[cfg(test)]
mod tests;
