//! The app settings: loaded at startup with the neural model, changed by the settings dialog,
//! and saved at once.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use gpui::Context;
use rohditor_app_dirs::AppDirs;
use rohditor_demosaic::DemosaicAlgorithm;
use rohditor_engine::models::{InstalledModel, ModelListing, ModelRegistry, ModelRole};
use rohditor_engine::plugins::{PluginRegistry, StagedPlugin};
use rohditor_engine::preview::ProcessorPreference;
use rohditor_engine::settings::{self, AppSettings};
use rohditor_neural::{ModelId, NeuralDemosaicer};

use super::Session;
use super::models::ModelDownloading;

/// The settings to start with, and what the session needs to change them later.
pub struct StartupSettings {
    pub settings: AppSettings,
    /// The processor for the whole run.
    pub processor: ProcessorPreference,
    /// Where they are saved; `None` when there is no configuration directory.
    pub config: Option<PathBuf>,
    /// Where the neural models are installed; `None` when there is no data directory.
    pub data: Option<PathBuf>,
    /// The loaded neural demosaic model, or why the neural demosaic cannot be chosen.
    pub neural: Result<ModelId, String>,
    /// The installed plugins, the enabled ones loaded.
    pub plugins: PluginRegistry,
    /// Where the live MCP socket listens when `allow_agent_edits` is enabled.
    pub mcp_socket: Option<PathBuf>,
    /// Where it is recorded what was published of each album.
    pub publish_records: Option<PathBuf>,
    /// Why the settings in use are not the saved ones.
    pub warning: Option<String>,
}

/// What the command line asks for.
#[derive(Debug, Default)]
pub struct StartupChoices {
    /// Chosen like in the settings dialog, so it is saved.
    pub demosaic: Option<DemosaicAlgorithm>,
    /// For this run only.
    pub processor: Option<ProcessorPreference>,
}

impl StartupSettings {
    /// Load the settings from the configuration directory, the neural model from the data
    /// directory and the plugins they leave enabled, and apply `choices`. The model is for the
    /// render worker, which starts before the session.
    pub fn load(
        directories: &AppDirs,
        choices: StartupChoices,
    ) -> (Self, Option<Arc<NeuralDemosaicer>>) {
        let config = directories.config.clone();
        let data = directories.data.clone();
        let loaded = settings::load(config.as_deref());
        let mut chosen = loaded.settings.clone();
        if let Some(demosaic) = choices.demosaic {
            chosen.set_demosaic(demosaic);
        }
        let processor = ProcessorPreference::for_run(&chosen, choices.processor);
        let plugins = PluginRegistry::discover(
            directories.plugins().as_deref(),
            directories.plugin_cache().as_deref(),
            &chosen,
        );
        let model = rohditor_engine::models::load_installed_with_plugins(
            data.as_deref(),
            &chosen,
            plugins.models(),
        );
        let neural = model
            .as_ref()
            .map(|model| model.model_id())
            .map_err(Clone::clone);
        let (settings, neural_warning) = neural.as_ref().err().map_or_else(
            || (chosen.clone(), None),
            |reason| settings::without_neural(&chosen, reason),
        );
        // A choice the run cannot use (neural without its model) is not saved.
        let save_warning = (settings != loaded.settings && settings == chosen)
            .then(|| save(config.as_deref(), &settings))
            .flatten();
        crate::theme::set_color_theme(settings.color_theme());
        let startup = Self {
            settings,
            processor,
            config,
            data,
            neural,
            plugins,
            mcp_socket: directories.mcp_socket(),
            publish_records: directories.publish_records(),
            warning: neural_warning.or(save_warning).or(loaded.warning),
        };
        (startup, model.ok())
    }
}

/// Save `settings`; the warning to show when that fails.
pub(super) fn save(config: Option<&Path>, settings: &AppSettings) -> Option<String> {
    settings::save(config, settings).err().map(|error| {
        log::warn!("the settings could not be saved: {error}");
        format!("The setting is used now, but could not be saved: {error}")
    })
}

/// Both warnings, when two files were unusable at startup, one after the other.
pub(super) fn join_warnings(first: Option<String>, second: Option<String>) -> Option<String> {
    match (first, second) {
        (Some(first), Some(second)) => Some(format!("{first} {second}")),
        (first, second) => first.or(second),
    }
}

/// A local plugin operation in the Settings dialog. Review owns the validated staging guard;
/// cancelling it drops the candidate without touching the installed bundle.
pub(super) enum PluginOperation {
    Preparing { id: Option<String> },
    Review(Box<StagedPlugin>),
    Committing { id: String, update: bool },
    Removing(String),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum PluginConfirmation {
    Remove(String),
    Capabilities(String),
}

/// What the session keeps besides the settings in use.
pub(super) struct SettingsFile {
    pub(super) config: Option<PathBuf>,
    pub(super) data: Option<PathBuf>,
    /// The model the render worker has for this run, or why there is none.
    neural: Result<ModelId, String>,
    /// Registry id of the demosaic model loaded at startup, if any.
    pub(super) loaded_demosaic_id: Option<String>,
    /// Cached listing of models in `<data>/models`, refreshed after install or remove.
    pub(super) models: ModelListing,
    /// A model install started from the settings dialog during this run.
    pub(super) model_install: Option<ModelInstall>,
    /// Mask model downloads started from the settings dialog that are still running.
    pub(super) downloads: BTreeMap<ModelRole, ModelDownloading>,
    /// The installed plugins; they follow the settings' enable/disable choices.
    pub(super) plugins: PluginRegistry,
    /// The local install/update/remove currently shown in Settings.
    pub(super) plugin_operation: Option<PluginOperation>,
    /// Identifies the latest operation so late background results can be ignored.
    pub(super) plugin_operation_serial: u64,
    /// Inline Remove/capability confirmation; unlike a modal, this does not replace Settings.
    pub(super) plugin_confirmation: Option<PluginConfirmation>,
    mcp_socket: Option<PathBuf>,
    pub(super) publish_records: Option<PathBuf>,
    pub(super) warning: Option<String>,
}

/// A model install from the settings dialog. The render worker gets its demosaic model at startup,
/// so an installed demosaic model is used after a restart.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ModelInstall {
    Installing,
    Installed {
        id: String,
        name: String,
        role: ModelRole,
    },
}

impl SettingsFile {
    pub(super) fn new(startup: StartupSettings) -> (AppSettings, ProcessorPreference, Self) {
        let models = startup
            .data
            .as_deref()
            .map(|dir| {
                ModelRegistry::new(dir)
                    .with_plugins(startup.plugins.models())
                    .available()
            })
            .unwrap_or_default();
        let loaded_demosaic_id = startup
            .neural
            .is_ok()
            .then(|| {
                models
                    .active(
                        ModelRole::Demosaic,
                        startup.settings.active_model(ModelRole::Demosaic),
                    )
                    .map(|model| model.id.clone())
            })
            .flatten();
        let file = Self {
            config: startup.config,
            data: startup.data,
            neural: startup.neural,
            loaded_demosaic_id,
            models,
            model_install: None,
            downloads: BTreeMap::new(),
            plugins: startup.plugins,
            plugin_operation: None,
            plugin_operation_serial: 0,
            plugin_confirmation: None,
            mcp_socket: startup.mcp_socket,
            publish_records: startup.publish_records,
            warning: startup.warning,
        };
        (startup.settings, startup.processor, file)
    }
}

impl Session {
    /// Where the settings, presets and style skills are kept; `None` when there is no
    /// configuration directory.
    pub fn config_directory(&self) -> Option<&Path> {
        self.settings_file.config.as_deref()
    }

    pub fn mcp_socket(&self) -> Option<&Path> {
        self.settings_file.mcp_socket.as_deref()
    }

    pub(super) fn refresh_models(&mut self) {
        let listing = self
            .settings_file
            .data
            .as_deref()
            .map(|dir| ModelRegistry::new(dir).list())
            .unwrap_or_default();
        self.set_model_listing(listing);
    }

    pub(super) fn set_model_listing(&mut self, mut listing: ModelListing) {
        self.settings_file.plugins.models().append_to(&mut listing);
        self.settings_file.models = listing;
    }

    pub fn settings(&self) -> &AppSettings {
        &self.renderer.settings
    }

    /// Why the neural demosaic cannot be chosen; `None` when its model is loaded.
    pub fn neural_unavailable(&self) -> Option<&str> {
        self.settings_file.neural.as_ref().err().map(String::as_str)
    }

    /// Why the neural demosaic cannot be chosen, to tell the user who chose it; `None` when its
    /// model is loaded.
    pub fn neural_refusal(&self) -> Option<String> {
        let reason = self.neural_unavailable()?;
        let installed = matches!(
            self.model_install(),
            Some(ModelInstall::Installed {
                role: ModelRole::Demosaic,
                ..
            })
        ) || self.models().for_role(ModelRole::Demosaic).next().is_some();
        Some(if installed {
            "Neural can be chosen after Rohditor restarts with the installed model.".to_owned()
        } else {
            format!("Neural is unavailable: {reason}. Install a model in the settings.")
        })
    }

    /// The neural model the render worker uses in this run.
    pub fn neural_model(&self) -> Option<ModelId> {
        self.settings_file.neural.as_ref().ok().copied()
    }

    /// Registry id of the demosaic model loaded for this run, if any.
    pub fn loaded_demosaic_id(&self) -> Option<&str> {
        self.settings_file.loaded_demosaic_id.as_deref()
    }

    /// Installed and broken models in `<data>/models`.
    pub fn models(&self) -> &ModelListing {
        &self.settings_file.models
    }

    /// The active upscale package, if one is installed.
    pub fn active_upscale_model(&self) -> Option<&InstalledModel> {
        self.models().active(
            ModelRole::Upscale,
            self.settings().active_model(ModelRole::Upscale),
        )
    }

    /// The installed plugins and their status.
    pub fn plugins(&self) -> &PluginRegistry {
        &self.settings_file.plugins
    }

    /// Choose the main folder for published albums, or none. The settings dialog warns when
    /// `folder` cannot be used.
    pub fn set_publish_folder(&mut self, folder: Option<PathBuf>, cx: &mut Context<Self>) {
        let mut set = Ok(());
        self.change_settings(|settings| set = settings.set_publish_folder(folder), cx);
        if let Err(error) = set {
            self.settings_file.warning = Some(error.to_string());
            cx.notify();
        }
    }

    /// Turn the installed plugin `id` on or off, and save that.
    pub fn set_plugin_enabled(&mut self, id: &str, enabled: bool, cx: &mut Context<Self>) {
        if self.settings_file.plugin_operation.is_some() {
            return;
        }
        self.change_settings(|settings| settings.set_plugin_enabled(id, enabled), cx);
        self.refresh_models();
        self.masks.models_changed();
    }

    /// The model install started in this run, if any.
    pub fn model_install(&self) -> Option<&ModelInstall> {
        self.settings_file.model_install.as_ref()
    }

    /// What the settings dialog warns about: the settings in use are not the saved ones (they
    /// did not load or did not save), or a model could not be installed.
    pub fn settings_warning(&self) -> Option<&str> {
        self.settings_file.warning.as_deref()
    }

    /// Change a setting and use it at once. A plugin commit/removal defers only the disk write,
    /// so callers keep their immediate side effects and completion can merge its own plugin-specific
    /// change into the latest settings instead of overwriting them.
    pub fn change_settings(
        &mut self,
        change: impl FnOnce(&mut AppSettings),
        cx: &mut Context<Self>,
    ) {
        let defer_save = self.plugin_settings_save_deferred();
        let mut next = self.renderer.settings.clone();
        change(&mut next);
        if next == self.renderer.settings {
            return;
        }
        let changes_pixels = self.renderer.settings.changes_pixels(&next);
        if next.color_theme() != self.renderer.settings.color_theme() {
            // Every view reads the theme while it renders.
            crate::theme::set_color_theme(next.color_theme());
            cx.refresh_windows();
        }
        self.renderer.settings = next;
        if !self.renderer.settings.write_smart_previews() {
            self.smart_previews.cancel_all();
        } else {
            self.refresh_open_smart_preview();
        }
        // Load a plugin that was turned on before anything renders with it.
        self.settings_file.plugins.apply(&self.renderer.settings);
        self.plugin_presets_changed();
        if changes_pixels {
            // A pick samples the pixels it was started on.
            self.stop_picking(cx);
            self.refresh_plugin_snapshot();
            self.refresh_headroom_overlay();
            self.remove_retired_images(cx);
            self.queue_preview();
        }
        if !defer_save {
            self.settings_file.warning = save(
                self.settings_file.config.as_deref(),
                &self.renderer.settings,
            );
        }
        cx.notify();
    }
}

#[cfg(test)]
mod tests {
    use super::join_warnings;

    #[test]
    fn two_startup_warnings_are_both_kept() {
        let warning = |text: &str| Some(text.to_owned());
        assert_eq!(join_warnings(None, None), None);
        assert_eq!(join_warnings(warning("a."), None), warning("a."));
        assert_eq!(join_warnings(None, warning("b.")), warning("b."));
        assert_eq!(
            join_warnings(warning("a."), warning("b.")),
            warning("a. b.")
        );
    }
}
