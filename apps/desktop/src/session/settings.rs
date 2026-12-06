//! The app settings: loaded at startup with the neural model, changed by the settings dialog,
//! and saved at once.

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, PoisonError};

use gpui::{AppContext as _, Context};
use rohditor_demosaic::DemosaicAlgorithm;
use rohditor_engine::preview::ProcessorPreference;
use rohditor_engine::settings::{self, AppSettings, ColorTheme};
use rohditor_neural::{ModelId, NeuralDemosaicer};

use super::Session;

/// The settings to start with, and what the session needs to change them later.
pub struct StartupSettings {
    pub settings: AppSettings,
    /// The processor for the whole run.
    pub processor: ProcessorPreference,
    /// Where they are saved; `None` when there is no configuration directory.
    pub config: Option<PathBuf>,
    /// Where the neural model is installed; `None` when there is no data directory.
    pub data: Option<PathBuf>,
    /// The loaded neural model, or why the neural demosaic cannot be chosen.
    pub neural: Result<ModelId, String>,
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
    /// Load the settings from `config` and the neural model from `data`, and apply `choices`.
    /// The model is for the render worker, which starts before the session.
    pub fn load(
        config: Option<PathBuf>,
        data: Option<PathBuf>,
        choices: StartupChoices,
    ) -> (Self, Option<Arc<NeuralDemosaicer>>) {
        let loaded = settings::load(config.as_deref());
        let mut chosen = loaded.settings;
        if let Some(demosaic) = choices.demosaic {
            chosen.set_demosaic(demosaic);
        }
        let processor = ProcessorPreference::for_run(chosen, choices.processor);
        let model = rohditor_engine::models::load_installed(data.as_deref(), chosen.cpu_only());
        let neural = model
            .as_ref()
            .map(|model| model.model_id())
            .map_err(Clone::clone);
        let (settings, neural_warning) = neural.as_ref().err().map_or((chosen, None), |reason| {
            settings::without_neural(chosen, reason)
        });
        // A choice the run cannot use (neural without its model) is not saved.
        let save_warning = (settings != loaded.settings && settings == chosen)
            .then(|| save(config.as_deref(), settings))
            .flatten();
        apply_color_theme(settings.color_theme(), data.as_deref());
        let startup = Self {
            settings,
            processor,
            config,
            data,
            neural,
            warning: neural_warning.or(save_warning).or(loaded.warning),
        };
        (startup, model.ok())
    }
}

/// Use `color_theme` in the UI and for the installed app icon.
fn apply_color_theme(color_theme: ColorTheme, data: Option<&Path>) {
    crate::theme::set_color_theme(color_theme);
    update_installed_icon(color_theme, data);
}

/// `data` is `$XDG_DATA_HOME/rohditor`, so the installed icon lives below its parent.
fn update_installed_icon(color_theme: ColorTheme, data: Option<&Path>) {
    if let Some(data_home) = data.and_then(Path::parent) {
        crate::app_icon::update_installed(&crate::app_icon::installed_path(data_home), color_theme);
    }
}

/// Save `settings`; the warning to show when that fails.
fn save(config: Option<&Path>, settings: AppSettings) -> Option<String> {
    settings::save(config, settings).err().map(|error| {
        log::warn!("the settings could not be saved: {error}");
        format!("The setting is used now, but could not be saved: {error}")
    })
}

/// What the session keeps besides the settings in use.
pub(super) struct SettingsFile {
    config: Option<PathBuf>,
    pub(super) data: Option<PathBuf>,
    /// The model the render worker has for this run, or why there is none.
    neural: Result<ModelId, String>,
    /// A model install started from the settings dialog during this run.
    pub(super) model_install: Option<ModelInstall>,
    pub(super) warning: Option<String>,
}

/// A model install from the settings dialog. The render worker gets its model at startup, so an
/// installed model is used after a restart.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ModelInstall {
    Installing,
    Installed(ModelId),
}

impl SettingsFile {
    pub(super) fn new(startup: StartupSettings) -> (AppSettings, ProcessorPreference, Self) {
        let file = Self {
            config: startup.config,
            data: startup.data,
            neural: startup.neural,
            model_install: None,
            warning: startup.warning,
        };
        (startup.settings, startup.processor, file)
    }
}

impl Session {
    pub fn settings(&self) -> AppSettings {
        self.renderer.settings
    }

    /// Why the neural demosaic cannot be chosen; `None` when its model is loaded.
    pub fn neural_unavailable(&self) -> Option<&str> {
        self.settings_file.neural.as_ref().err().map(String::as_str)
    }

    /// The neural model the render worker uses in this run.
    pub fn neural_model(&self) -> Option<ModelId> {
        self.settings_file.neural.as_ref().ok().copied()
    }

    /// The model install started in this run, if any.
    pub fn model_install(&self) -> Option<ModelInstall> {
        self.settings_file.model_install
    }

    /// What the settings dialog warns about: the settings in use are not the saved ones (they
    /// did not load or did not save), or a model could not be installed.
    pub fn settings_warning(&self) -> Option<&str> {
        self.settings_file.warning.as_deref()
    }

    /// Change a setting, use it at once and save it.
    pub fn change_settings(
        &mut self,
        change: impl FnOnce(&mut AppSettings),
        cx: &mut Context<Self>,
    ) {
        let mut next = self.renderer.settings;
        change(&mut next);
        if next == self.renderer.settings {
            return;
        }
        let changes_pixels = self.renderer.settings.changes_pixels(next);
        if next.color_theme() != self.renderer.settings.color_theme() {
            let data = self.settings_file.data.clone();
            // Every view reads the theme while it renders.
            crate::theme::set_color_theme(next.color_theme());
            // Writes take turns and each reads the theme when its turn comes, not when it was
            // queued, so quick changes always leave the latest theme's icon installed.
            cx.background_spawn(async move {
                static ICON_WRITE: Mutex<()> = Mutex::new(());
                let _turn = ICON_WRITE.lock().unwrap_or_else(PoisonError::into_inner);
                update_installed_icon(crate::theme::color_theme(), data.as_deref());
            })
            .detach();
            cx.refresh_windows();
        }
        self.renderer.settings = next;
        if changes_pixels {
            // A pick samples the pixels it was started on.
            self.stop_picking(cx);
            self.queue_preview();
        }
        self.settings_file.warning = save(self.settings_file.config.as_deref(), next);
        cx.notify();
    }
}
