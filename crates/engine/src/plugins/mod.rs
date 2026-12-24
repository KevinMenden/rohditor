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

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use rohditor_plugin::{
    BundleSnapshot, COMPONENT_FILE, Capability, LoadError, MANIFEST_FILE, MAX_COMPONENT_BYTES,
    Manifest, Plugin, PluginBundle, PluginHost, fingerprint_bundle, snapshot_bundle,
};
use tracing::warn;

use crate::models::plugin_packs::{self, RegisteredModels};
use crate::models::{ModelListing, PluginModels};
use crate::presets::{self, PackListing};
use crate::settings::AppSettings;
use crate::staging;

mod adjustments;
mod install;
mod recipe_check;

pub use adjustments::{PluginAdjustment, default_value, param_value};
pub use install::{PluginUpdate, StagedPlugin, remove_plugin, remove_plugin_if_unchanged};
pub use recipe_check::PluginEditWarning;

/// Identity of an installed bundle for lifecycle race checks, with a frontend-friendly error.
pub fn fingerprint_plugin_bundle(directory: &Path) -> Result<String, String> {
    fingerprint_bundle(directory).map_err(|error| error.to_string())
}

/// Where a listed plugin stands.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PluginStatus {
    /// Loaded and on.
    Enabled,
    /// Turned off by the user. Its component is not compiled until it is turned on.
    Disabled,
    /// The user still needs to accept the declared capabilities before it can run.
    ConsentRequired(String),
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
    /// Enabled data contributions use this immutable bundle; there is no component to load.
    DataOnly(Arc<BundleSnapshot>),
    /// The manifest is valid, but its capabilities have not been accepted.
    ConsentRequired(String),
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

    /// Whole-bundle identity at call time, used to protect a reviewed removal.
    pub fn fingerprint(&self) -> Result<String, String> {
        fingerprint_bundle(&self.dir).map_err(|error| error.to_string())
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
            LoadState::ConsentRequired(reason) => PluginStatus::ConsentRequired(reason.clone()),
            LoadState::Ready(plugin) => plugin.fault().map_or(PluginStatus::Enabled, |fault| {
                PluginStatus::RuntimeDisabled(fault.to_string())
            }),
            LoadState::DataOnly(_) => PluginStatus::Enabled,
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

    fn loaded_fingerprint(&self) -> Option<&str> {
        match &self.loaded {
            LoadState::Ready(plugin) => plugin.bundle_fingerprint(),
            LoadState::DataOnly(snapshot) => Some(snapshot.fingerprint()),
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
        if let Some(directory) = plugins_dir
            && let Err(error) = staging::recover_replacements(directory)
        {
            warn!(
                "could not recover a plugin replacement in {}: {error}",
                directory.display()
            );
        }
        let lock = plugins_dir.map(staging::directory_lock);
        let _guard = lock
            .as_ref()
            .map(|lock| lock.lock().unwrap_or_else(|error| error.into_inner()));
        let mut registry = Self::scan(plugins_dir, cache_dir);
        registry.apply_unlocked(settings);
        registry
    }

    /// Read the installed folders without loading their components.
    fn scan(plugins_dir: Option<&Path>, cache_dir: Option<&Path>) -> Self {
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
        Self {
            dir: plugins_dir.map(Path::to_owned),
            host,
            plugins,
            cache_dir: cache_dir.map(Path::to_owned),
            models: PluginModels::default(),
        }
    }

    /// Follow the enable/disable and capability choices in `settings`, loading plugins that
    /// became runnable. An already loaded runtime is retained until a lifecycle [`Self::reload`]
    /// for its id.
    pub fn apply(&mut self, settings: &AppSettings) {
        let lock = self.dir.as_deref().map(staging::directory_lock);
        let _guard = lock
            .as_ref()
            .map(|lock| lock.lock().unwrap_or_else(|error| error.into_inner()));
        self.apply_unlocked(settings);
    }

    /// Apply settings while the caller holds the plugin-directory lock.
    fn apply_unlocked(&mut self, settings: &AppSettings) {
        let mut models = Vec::new();
        for plugin in &mut self.plugins {
            let was_enabled = plugin.enabled;
            plugin.enabled = settings.plugin_enabled(&plugin.id);
            if plugin.enabled
                && (!was_enabled
                    || matches!(
                        plugin.loaded,
                        LoadState::NotYet | LoadState::ConsentRequired(_)
                    ))
            {
                revalidate(plugin);
            }
            if plugin.enabled
                && self.host.is_none()
                && plugin
                    .manifest
                    .as_ref()
                    .is_some_and(|manifest| !manifest.adjustments.is_empty())
            {
                self.host = Some(PluginHost::new(self.cache_dir.as_deref()).map_err(|error| {
                    warn!("plugins cannot run: {error}");
                    error.to_string()
                }));
            }
            let missing = plugin
                .manifest
                .as_ref()
                .map_or_else(BTreeSet::new, |manifest| {
                    missing_capabilities(settings, manifest)
                });
            if plugin.enabled && !missing.is_empty() {
                plugin.loaded = LoadState::ConsentRequired(consent_reason(&missing));
                plugin.models = None;
                plugin.presets = None;
            } else {
                if plugin.enabled
                    && matches!(
                        plugin.loaded,
                        LoadState::NotYet | LoadState::ConsentRequired(_)
                    )
                {
                    plugin.loaded = load(self.host.as_ref(), plugin, self.cache_dir.as_deref());
                }
                if !plugin.enabled {
                    // Revalidate on the next enable; files may have been replaced while off.
                    plugin.models = None;
                    plugin.presets = None;
                }
            }
            if plugin.status() == PluginStatus::Enabled {
                let bundle = match &plugin.loaded {
                    LoadState::Ready(runtime) => PluginBundle::Runtime(Arc::clone(runtime)),
                    LoadState::DataOnly(snapshot) => PluginBundle::Snapshot(Arc::clone(snapshot)),
                    _ => continue,
                };
                // Registered once per enable, so a toggle does not re-read the model packs.
                let listing = plugin.models.get_or_insert_with(|| {
                    plugin
                        .manifest
                        .as_ref()
                        .map(|manifest| {
                            plugin_packs::register(
                                manifest,
                                bundle.clone(),
                                self.cache_dir.as_deref(),
                            )
                        })
                        .unwrap_or_default()
                });
                plugin.presets.get_or_insert_with(|| {
                    plugin
                        .manifest
                        .as_ref()
                        .map(|manifest| presets::register_pack(manifest, bundle.clone()))
                        .unwrap_or_default()
                });
                models.push(RegisteredModels {
                    installed_dir: plugin.dir.clone(),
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

    /// Rescan after `changed_id` was installed, updated or removed. Other ids keep their loaded
    /// runtimes and cache generations; the changed id is loaded afresh by [`Self::apply`]. The
    /// live [`PluginModels`] handle held by mask workers is preserved.
    pub fn reload(&mut self, settings: &AppSettings, changed_id: &str) {
        if let Some(directory) = self.dir.as_deref()
            && let Err(error) = staging::recover_replacements(directory)
        {
            warn!(
                "could not recover a plugin replacement in {}: {error}",
                directory.display()
            );
        }
        let lock = self.dir.as_deref().map(staging::directory_lock);
        let _guard = lock
            .as_ref()
            .map(|lock| lock.lock().unwrap_or_else(|error| error.into_inner()));
        let fresh = Self::scan(self.dir.as_deref(), self.cache_dir.as_deref());
        let mut old = std::mem::take(&mut self.plugins);
        self.dir = fresh.dir;
        self.host = fresh.host;
        self.cache_dir = fresh.cache_dir;
        self.plugins = fresh
            .plugins
            .into_iter()
            .map(|fresh_plugin| {
                if fresh_plugin.id == changed_id {
                    return fresh_plugin;
                }
                old.iter()
                    .position(|installed| installed.id == fresh_plugin.id)
                    .map_or(fresh_plugin, |index| old.swap_remove(index))
            })
            .collect();
        // Rebuild through the existing handle, so workers that cloned it before the reload see
        // the new contributions too. Unchanged plugins retain their listings and loaded Arcs.
        self.apply_unlocked(settings);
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

    /// Where compiled components, bundle snapshots and extracted model packs are cached.
    #[must_use]
    pub fn cache_dir(&self) -> Option<&Path> {
        self.cache_dir.as_deref()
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

/// Re-read a plugin before an enable or consent decision. An unchanged loaded bundle keeps its
/// runtime; a replaced bundle must pass consent for its new manifest before anything loads.
fn revalidate(plugin: &mut InstalledPlugin) {
    let previous = plugin.loaded_fingerprint().map(str::to_owned);
    let unchanged = previous.is_some()
        && fingerprint_bundle(&plugin.dir).ok().as_deref() == previous.as_deref();
    match read_manifest(&plugin.id, &plugin.dir) {
        Ok(manifest) => {
            plugin.manifest = Some(manifest);
            if !unchanged {
                plugin.loaded = LoadState::NotYet;
                plugin.models = None;
                plugin.presets = None;
            }
        }
        Err(reason) => {
            plugin.manifest = None;
            plugin.loaded = LoadState::Failed(reason);
            plugin.models = None;
            plugin.presets = None;
        }
    }
}

/// The manifest capabilities that the user has not accepted for this plugin.
fn missing_capabilities(settings: &AppSettings, manifest: &Manifest) -> BTreeSet<Capability> {
    let accepted = settings.accepted_plugin_capabilities(&manifest.id);
    manifest
        .capabilities
        .iter()
        .filter(|capability| {
            accepted.is_none_or(|accepted| !accepted.contains(capability.stable_name()))
        })
        .copied()
        .collect()
}

fn consent_reason(missing: &BTreeSet<Capability>) -> String {
    let names = missing
        .iter()
        .map(|capability| capability.stable_name())
        .collect::<Vec<_>>()
        .join(", ");
    format!("the user has not accepted: {names}")
}

/// The plugin folders in `dir`, by name. Files, links and hidden folders are skipped, and so are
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
        .filter(|entry| {
            entry
                .file_type()
                .is_ok_and(|file_type| file_type.is_dir() && !file_type.is_symlink())
        })
        .filter_map(|entry| Some((entry.file_name().into_string().ok()?, entry.path())))
        .filter(|(name, _)| !name.starts_with('.'))
        .collect();
    folders.sort();
    folders
}

/// Root manifest and component files must be regular files, not links followed out of the bundle.
fn regular_file(path: &Path) -> Result<(), String> {
    let metadata = std::fs::symlink_metadata(path)
        .map_err(|error| format!("could not inspect {}: {error}", path.display()))?;
    if metadata.file_type().is_file() && !metadata.file_type().is_symlink() {
        Ok(())
    } else {
        Err(format!(
            "{} is not a regular file; links are not allowed",
            path.display()
        ))
    }
}

/// The manifest of the plugin folder `id`, which must declare that id.
fn read_manifest(id: &str, dir: &Path) -> Result<Manifest, String> {
    regular_file(&dir.join(MANIFEST_FILE))?;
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
fn load(
    host: Option<&Result<PluginHost, String>>,
    plugin: &InstalledPlugin,
    cache_dir: Option<&Path>,
) -> LoadState {
    if plugin
        .manifest
        .as_ref()
        .is_some_and(|manifest| manifest.adjustments.is_empty())
    {
        return match snapshot_bundle(&plugin.dir, cache_dir) {
            Ok(snapshot) => LoadState::DataOnly(Arc::new(snapshot)),
            Err(error) => LoadState::Failed(load_failure(&plugin.id, &error)),
        };
    }
    let component = plugin.dir.join(COMPONENT_FILE);
    if let Err(reason) = regular_file(&component) {
        return LoadState::Failed(reason);
    }
    match std::fs::metadata(&component) {
        Ok(metadata) if metadata.len() <= MAX_COMPONENT_BYTES => {}
        Ok(_) => {
            return LoadState::Failed(format!("the component exceeds {MAX_COMPONENT_BYTES} bytes"));
        }
        Err(error) => {
            return LoadState::Failed(format!(
                "could not inspect {}: {error}",
                component.display()
            ));
        }
    }
    match host {
        Some(Ok(host)) => match host.load_snapshot(&plugin.dir, cache_dir) {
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
mod install_tests;
#[cfg(test)]
mod preset_pack_tests;
#[cfg(test)]
mod tests;
