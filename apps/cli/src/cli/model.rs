//! `model`: install, list, select and remove neural models, and load the active neural demosaic
//! model for `--demosaic neural`.
//!
//! Models live in the `models` folder of the Rohditor data directory and the active choices in
//! the settings of the configuration directory (see [`AppDirs`]), both shared with the desktop
//! app. A model is a `.dtmodel` package (darktable's format) or a single `.onnx` file, which is
//! installed as Rohditor's own neural demosaic model.

use std::fmt::Write as _;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use anyhow::{Context, Result, anyhow, bail};
use clap::{Args, Subcommand};
use rohditor_app_dirs::AppDirs;
use rohditor_core::NeuralModels;
use rohditor_edit::DemosaicMethod;
use rohditor_engine::models::{
    DemosaicModels, InstalledModel, ModelListing, ModelRegistry, ModelRole,
};
use rohditor_engine::plugins::PluginRegistry;
use rohditor_engine::settings::{self, AppSettings};
use rohditor_neural::{Backend, LazyDemosaicer, NeuralDemosaicer, UpscaleFactor, Upscaler};
use rohditor_sidecar::{PhotoId, load_recipe};

use super::output::write_stdout;
use super::plugin::PluginsDirArgs;

#[derive(Debug, Subcommand)]
pub(super) enum ModelCommand {
    /// List the installed models by task, marking the active ones.
    List,
    /// Install a `.dtmodel` package or an `.onnx` neural demosaic model, replacing an installed
    /// model with the same id.
    Install {
        /// For example `rawdenoise-nind.dtmodel` or `ml/runs/shippable/export/model.onnx`.
        file: PathBuf,
    },
    /// Make an installed model the active one for its task.
    Select {
        /// The model's id, as `model list` shows it.
        id: String,
    },
    /// Remove an installed model.
    Remove {
        /// The model's id, as `model list` shows it.
        id: String,
    },
}

pub(super) fn model(command: &ModelCommand) -> Result<()> {
    let registry = registry(&PluginsDirArgs::default().discover()?)?;
    match command {
        ModelCommand::List => {
            let settings = settings::load(config_directory().as_deref()).settings;
            write_stdout(&list(&registry.available(), &settings))
        }
        ModelCommand::Install { file } => match registry.install(file) {
            Ok(model) => write_stdout(&format!(
                "Installed {} ({}) for {} to {}",
                model.id,
                model.name(),
                model.role,
                model.path.display()
            )),
            Err(error) if error.committed => {
                eprintln!("warning: {error}");
                Ok(())
            }
            Err(error) => Err(anyhow!(error)),
        },
        ModelCommand::Select { id } => {
            let listing = registry.available();
            let Some(model) = listing.models.iter().find(|model| model.id == *id) else {
                bail!("no model '{id}' is installed; see `rohditor-cli model list`");
            };
            if !model.role.is_selectable() {
                bail!("{} is the only model for {}", model.id, model.role);
            }
            let config = config_directory();
            let loaded = settings::load(config.as_deref());
            if let Some(warning) = loaded.warning {
                bail!("the settings were not changed: {warning}");
            }
            let mut chosen = loaded.settings;
            chosen.set_active_model(model.role, model.id.clone());
            settings::save(config.as_deref(), &chosen).context("could not save the settings")?;
            write_stdout(&format!(
                "{} is now the active {} model",
                model.id, model.role
            ))
        }
        ModelCommand::Remove { id } => match registry.remove(id) {
            Ok(path) => write_stdout(&format!("Removed {id} from {}", path.display())),
            Err(error) if error.committed => {
                eprintln!("warning: {error}");
                Ok(())
            }
            Err(error) => Err(anyhow!(error)),
        },
    }
}

/// `model list`: each role's models, `*` before the active one, then the broken packages.
fn list(listing: &ModelListing, settings: &AppSettings) -> String {
    let mut text = String::new();
    for role in ModelRole::ALL {
        let _ = writeln!(text, "{role}:");
        let active = listing
            .active(role, settings.active_model(role))
            .map(|model| model.id.as_str());
        let mut models = listing.for_role(role).peekable();
        if models.peek().is_none() {
            let _ = writeln!(text, "    (none installed)");
        }
        for model in models {
            let marker = if Some(model.id.as_str()) == active {
                '*'
            } else {
                ' '
            };
            let _ = writeln!(text, "  {marker} {}", describe(model));
        }
    }
    for broken in &listing.broken {
        let _ = writeln!(text, "unusable: {} ({})", broken.id, broken.reason);
    }
    text.pop();
    text
}

/// One model's line: its id, name, version and license.
fn describe(model: &InstalledModel) -> String {
    let mut line = format!("{} ({}", model.id, model.name());
    if let Some(manifest) = model.manifest() {
        let _ = write!(line, ", version {}", manifest.version);
        if let Some(license) = &manifest.card.license {
            let _ = write!(line, ", {license}");
        }
    }
    line.push(')');
    if let rohditor_engine::models::ModelSource::Plugin(source) = &model.source {
        let _ = write!(line, " [plugin: {}, read-only]", source.name);
    }
    line
}

/// Model options for `--demosaic neural` and `--upscale`.
#[derive(Debug, Clone, Default, Args)]
pub(super) struct NeuralArgs {
    /// Model for the neural demosaic instead of the active one and of those that edits name.
    #[arg(long = "neural-model", value_name = "FILE")]
    model: Option<PathBuf>,

    /// Run neural inference (demosaic and upscale) on the CPU instead of the GPU.
    #[arg(long = "neural-cpu")]
    cpu: bool,
}

impl NeuralArgs {
    #[must_use]
    pub(super) const fn backend(&self) -> Backend {
        if self.cpu { Backend::Cpu } else { Backend::Gpu }
    }

    /// The `--neural-model` file for every photo if given, otherwise the installed models and those
    /// from **Model packs** of `plugins`. The one for photos that name none is loaded already.
    pub(super) fn load(&self, plugins: &PluginRegistry) -> Result<Arc<dyn NeuralModels>> {
        if let Some(path) = &self.model {
            return self.load_file(path);
        }
        let models = self.installed(plugins)?;
        load_active(models.as_ref())?;
        Ok(models)
    }

    /// The models for photos whose edits ask for the neural demosaic by `methods`. Without a
    /// usable one they are developed with another demosaic, so that only a warning says so, unless
    /// `--neural-model` names it.
    pub(super) fn load_for_edits(
        &self,
        methods: &[DemosaicMethod],
        plugins: &PluginRegistry,
    ) -> Result<Option<Arc<dyn NeuralModels>>> {
        if let Some(path) = &self.model {
            return self.load_file(path).map(Some);
        }
        let models = match self.installed(plugins) {
            Ok(models) => models,
            Err(error) => {
                eprintln!("warning: {error:#}");
                return Ok(None);
            }
        };
        // Models that edits name are loaded with their photo, which also warns without one.
        if methods.contains(&DemosaicMethod::Neural)
            && let Err(error) = load_active(models.as_ref())
        {
            eprintln!("warning: {error:#}");
        }
        Ok(Some(models))
    }

    fn load_file(&self, path: &Path) -> Result<Arc<dyn NeuralModels>> {
        let model = NeuralDemosaicer::load(path, self.backend())
            .with_context(|| format!("could not load the neural model {}", path.display()))?;
        Ok(Arc::new(LazyDemosaicer::from(Arc::new(model))))
    }

    fn installed(&self, plugins: &PluginRegistry) -> Result<Arc<dyn NeuralModels>> {
        let settings = settings::load(config_directory().as_deref()).settings;
        let models = DemosaicModels::new(self.cpu);
        models.choose(&registry(plugins)?.available(), &settings, false);
        Ok(models.current())
    }
}

/// The loaded model for photos whose edit names none.
pub(super) fn load_active(models: &dyn NeuralModels) -> Result<Arc<NeuralDemosaicer>> {
    let active = models.model(None).context(
        "no neural demosaic model is installed; install one with `rohditor-cli model install <FILE>` or pass --neural-model",
    )?;
    (active.get().cloned()).map_err(|error| anyhow!("could not load the neural model: {error}"))
}

/// How the saved edit of the photo `file` asks for the neural demosaic, if it does. A sidecar that
/// cannot be read is reported when the photo is developed.
pub(super) fn neural_method(file: &Path) -> Option<DemosaicMethod> {
    let recipe = load_recipe(&PhotoId::original(file)).ok()??;
    recipe.demosaic.filter(DemosaicMethod::is_neural)
}

/// Load the upscale `.dtmodel` directory for `factor` from `--upscale-model`,
/// or the active upscale model, which is an installed one or from a **Model pack** of `plugins`.
pub(super) fn load_upscaler(
    model_dir: Option<&Path>,
    factor: UpscaleFactor,
    backend: Backend,
    plugins: &PluginRegistry,
) -> Result<Arc<Upscaler>> {
    if let Some(dir) = model_dir {
        return Upscaler::load_package(dir, factor, backend)
            .map(Arc::new)
            .with_context(|| {
                format!(
                    "could not load {factor} upscale model package {}",
                    dir.display()
                )
            });
    }
    let registry = registry(plugins)?;
    let settings = settings::load(config_directory().as_deref()).settings;
    let model = registry.active(ModelRole::Upscale, &settings).context(
        "no upscale model is installed; install one with `rohditor-cli model install <FILE.dtmodel>` or pass --upscale-model",
    )?;
    ModelRegistry::load_upscaler(&model, factor, backend).with_context(|| {
        format!(
            "could not load {factor} upscale model {}",
            model.path.display()
        )
    })
}

fn registry(plugins: &PluginRegistry) -> Result<ModelRegistry> {
    let directories = AppDirs::locate();
    let directory = directories
        .data
        .as_deref()
        .context("could not determine the Rohditor data directory (no home directory)")?;
    Ok(ModelRegistry::new(directory).with_plugins(plugins.models()))
}

fn config_directory() -> Option<PathBuf> {
    AppDirs::locate().config
}
