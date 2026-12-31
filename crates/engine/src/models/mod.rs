//! The neural model registry: user-installed models in `<data directory>/models` and
//! read-only model packs supplied through [`ModelRegistry::with_plugins`].
//!
//! Models are not shipped in git or in the binaries. The user installs them, or downloads the
//! Subject and Sky mask models and the default upscale model from their pinned sources
//! ([`ModelDownload`]).
//! The frontend chooses the data directory (the same one for the desktop and CLI) and passes it
//! in. The directory holds:
//!
//! * `neural-demosaic.onnx`: Rohditor's own neural demosaic model.
//! * `masks/birefnet-lite/model.onnx` and `masks/skyseg/model.onnx`: Rohditor's Subject and Sky
//!   segmentation models (downloaded, or the output of `python -m rohditor_ml.masks.export`,
//!   `ml/masks.md`).
//! * `<id>/`: a **Model package** imported from a `.dtmodel` archive (`config.json` plus its ONNX
//!   files), named after its manifest id. The downloaded upscale model is one too.
//!
//! Names starting with `.` are an installer's staging or backup directories and are never
//! listed. Every model serves one [`ModelRole`]; for the selectable roles, the settings remember
//! which model is active (see [`ModelRegistry::active`]).

mod active_demosaic;
mod archive;
mod download;
mod install;
pub use install::ModelLifecycleError;
pub(crate) mod plugin_packs;

pub use active_demosaic::ActiveDemosaicModel;
pub use plugin_packs::{PluginModelSource, PluginModels};
#[cfg(test)]
mod tests;

use std::fmt;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use rohditor_edit::AiMaskKind;
use rohditor_neural::{
    Backend, ModelCard, ModelManifest, ModelPackage, ModelTask, NeuralDemosaicer, NeuralError,
    UpscaleFactor, Upscaler,
};
use tracing::{info, warn};

use crate::settings::AppSettings;
use crate::staging;

pub use download::{DownloadError, DownloadProgress, MODEL_DOWNLOADS, ModelDownload};

/// The job a model does in Rohditor. The registry is indexed by it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum ModelRole {
    /// The neural demosaic (and denoise): Rohditor's own model or a `rawdenoise` package with a
    /// `bayer_v1` variant.
    Demosaic,
    /// AI upscaling (`upscale` packages).
    Upscale,
    /// Click-to-select masks (`mask` packages: SAM 2.1, SegNext).
    InteractiveMask,
    /// Rohditor's Subject mask model.
    SubjectMask,
    /// Rohditor's Sky mask model.
    SkyMask,
}

impl ModelRole {
    pub const ALL: [Self; 5] = [
        Self::Demosaic,
        Self::Upscale,
        Self::InteractiveMask,
        Self::SubjectMask,
        Self::SkyMask,
    ];

    /// The roles the user picks a model for. Subject and Sky masks always use Rohditor's own.
    pub const SELECTABLE: [Self; 3] = [Self::Demosaic, Self::Upscale, Self::InteractiveMask];

    /// The name the settings file and the CLI use.
    #[must_use]
    pub const fn stable_name(self) -> &'static str {
        match self {
            Self::Demosaic => "demosaic",
            Self::Upscale => "upscale",
            Self::InteractiveMask => "interactive_mask",
            Self::SubjectMask => "subject_mask",
            Self::SkyMask => "sky_mask",
        }
    }

    #[must_use]
    pub fn from_stable_name(name: &str) -> Option<Self> {
        Self::ALL
            .into_iter()
            .find(|role| role.stable_name() == name)
    }

    /// The role of the model that makes AI masks of `kind`.
    #[must_use]
    pub const fn for_ai_mask(kind: AiMaskKind) -> Self {
        match kind {
            AiMaskKind::Subject => Self::SubjectMask,
            AiMaskKind::Sky => Self::SkyMask,
            AiMaskKind::Object => Self::InteractiveMask,
        }
    }

    #[must_use]
    pub const fn is_selectable(self) -> bool {
        matches!(self, Self::Demosaic | Self::Upscale | Self::InteractiveMask)
    }
}

impl fmt::Display for ModelRole {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.stable_name())
    }
}

/// One of Rohditor's own single-file models, at a fixed place in the models directory.
struct RohditorModel {
    id: &'static str,
    name: &'static str,
    role: ModelRole,
    /// The path below the models directory.
    relative: &'static [&'static str],
}

/// Rohditor's neural demosaic model, which `.onnx` installs replace.
const ROHDITOR_DEMOSAIC: RohditorModel = RohditorModel {
    id: "rohditor-neural-demosaic",
    name: "Rohditor neural demosaic",
    role: ModelRole::Demosaic,
    relative: &["neural-demosaic.onnx"],
};

const ROHDITOR_MODELS: [RohditorModel; 3] = [
    ROHDITOR_DEMOSAIC,
    RohditorModel {
        id: "rohditor-birefnet-lite",
        name: "Rohditor Subject (BiRefNet lite)",
        role: ModelRole::SubjectMask,
        relative: &["masks", "birefnet-lite", "model.onnx"],
    },
    RohditorModel {
        id: "rohditor-skyseg",
        name: "Rohditor Sky (SkySeg)",
        role: ModelRole::SkyMask,
        relative: &["masks", "skyseg", "model.onnx"],
    },
];

/// Directory names in the models directory that are not packages (Rohditor's mask models).
const RESERVED_NAMES: [&str; 1] = ["masks"];

/// What an installed model is.
#[derive(Debug, Clone, PartialEq)]
pub enum ModelSource {
    /// One of Rohditor's own single-file ONNX models.
    Rohditor,
    /// A model package; its manifest has the name, version and model card.
    Package(Box<ModelManifest>),
    /// A read-only package owned by an enabled plugin.
    Plugin(Box<PluginModelSource>),
}

/// A model in the registry.
#[derive(Debug, Clone, PartialEq)]
pub struct InstalledModel {
    /// The package's manifest id, or a fixed `rohditor-…` id for Rohditor's own models.
    pub id: String,
    pub role: ModelRole,
    /// The ONNX file of a Rohditor model, or the package directory.
    pub path: PathBuf,
    pub source: ModelSource,
}

impl InstalledModel {
    /// A human-readable name.
    #[must_use]
    pub fn name(&self) -> &str {
        match &self.source {
            ModelSource::Rohditor => ROHDITOR_MODELS
                .iter()
                .find(|model| model.id == self.id)
                .map_or(self.id.as_str(), |model| model.name),
            ModelSource::Package(manifest) => &manifest.name,
            ModelSource::Plugin(source) => &source.manifest.name,
        }
    }

    /// The package's manifest; `None` for Rohditor's own models.
    #[must_use]
    pub fn manifest(&self) -> Option<&ModelManifest> {
        match &self.source {
            ModelSource::Rohditor => None,
            ModelSource::Package(manifest) => Some(manifest),
            ModelSource::Plugin(source) => Some(&source.manifest),
        }
    }

    /// The package's model card (license, author, source); `None` for Rohditor's own models.
    #[must_use]
    pub fn card(&self) -> Option<&ModelCard> {
        self.manifest().map(|manifest| &manifest.card)
    }

    /// Upscale factors supported by this model (`2x` and/or `4x`), or empty for
    /// non-upscale models.
    #[must_use]
    pub fn upscale_factors(&self) -> Vec<UpscaleFactor> {
        let Some(manifest) = self.manifest() else {
            return Vec::new();
        };
        let ModelTask::Upscale(spec) = &manifest.task else {
            return Vec::new();
        };
        spec.variants
            .iter()
            .filter_map(|variant| UpscaleFactor::from_scale(variant.scale))
            .collect()
    }
}

/// A directory in the models directory that is not a usable package, listed so that it can be
/// removed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BrokenModel {
    pub id: String,
    pub path: PathBuf,
    pub reason: String,
    /// Owning plugin, if this is a read-only contribution rather than a user package.
    pub plugin_id: Option<String>,
}

impl BrokenModel {
    /// Plugin contributions are read-only; manage them through their owning plugin.
    #[must_use]
    pub fn is_plugin(&self) -> bool {
        self.plugin_id.is_some()
    }
}

/// Everything in the models directory, sorted by id.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct ModelListing {
    pub models: Vec<InstalledModel>,
    pub broken: Vec<BrokenModel>,
}

impl ModelListing {
    /// The usable models for `role`, sorted by id.
    pub fn for_role(&self, role: ModelRole) -> impl Iterator<Item = &InstalledModel> {
        self.models.iter().filter(move |model| model.role == role)
    }

    /// The model `selected` for `role` if it is installed, otherwise Rohditor's own
    /// model for it, otherwise the first one by id.
    #[must_use]
    pub fn active(&self, role: ModelRole, selected: Option<&str>) -> Option<&InstalledModel> {
        let chosen = selected.and_then(|id| self.for_role(role).find(|model| model.id == id));
        chosen
            .or_else(|| {
                self.for_role(role)
                    .find(|model| model.source == ModelSource::Rohditor)
            })
            .or_else(|| self.for_role(role).next())
    }
}

/// The models in `<data directory>/models`.
#[derive(Debug, Clone)]
pub struct ModelRegistry {
    directory: PathBuf,
    plugins: PluginModels,
}

impl ModelRegistry {
    #[must_use]
    pub fn new(data_directory: &Path) -> Self {
        Self {
            directory: data_directory.join("models"),
            plugins: PluginModels::default(),
        }
    }

    /// Include read-only contributions from the plugin registry. Clones share changes.
    #[must_use]
    pub fn with_plugins(mut self, plugins: PluginModels) -> Self {
        self.plugins = plugins;
        self
    }

    /// All selectable models, including enabled plugins. `list` deliberately remains
    /// restricted to user-installed models, which install/remove are allowed to mutate.
    #[must_use]
    pub fn available(&self) -> ModelListing {
        let mut listing = self.list();
        self.plugins.append_to(&mut listing);
        listing
    }

    /// The models directory.
    #[must_use]
    pub fn directory(&self) -> &Path {
        &self.directory
    }

    /// Where Rohditor's own model for `role` is (or would be) installed; `None` for the roles
    /// only packages serve.
    #[must_use]
    pub fn rohditor_path(&self, role: ModelRole) -> Option<PathBuf> {
        ROHDITOR_MODELS
            .iter()
            .find(|model| model.role == role)
            .map(|model| self.rohditor_model_path(model))
    }

    fn rohditor_model_path(&self, model: &RohditorModel) -> PathBuf {
        model
            .relative
            .iter()
            .fold(self.directory.clone(), |path, part| path.join(part))
    }

    /// Read the models directory. Only package manifests are read; no model is hashed or loaded.
    #[must_use]
    pub fn list(&self) -> ModelListing {
        let mut listing = ModelListing::default();
        for model in &ROHDITOR_MODELS {
            let path = self.rohditor_model_path(model);
            if path.is_file() {
                listing.models.push(InstalledModel {
                    id: model.id.to_owned(),
                    role: model.role,
                    path,
                    source: ModelSource::Rohditor,
                });
            }
        }
        for (id, path) in self.package_directories() {
            match open_package(&id, &path) {
                Ok(model) => listing.models.push(model),
                Err(reason) => listing.broken.push(BrokenModel {
                    id,
                    path,
                    reason,
                    plugin_id: None,
                }),
            }
        }
        listing.models.sort_by(|a, b| a.id.cmp(&b.id));
        listing.broken.sort_by(|a, b| a.id.cmp(&b.id));
        listing
    }

    /// The active model for `role`; see [`ModelListing::active`].
    #[must_use]
    pub fn active(&self, role: ModelRole, settings: &AppSettings) -> Option<InstalledModel> {
        self.available()
            .active(role, settings.active_model(role))
            .cloned()
    }

    /// The directories in the models directory that may be packages, with their names.
    fn package_directories(&self) -> Vec<(String, PathBuf)> {
        if let Err(error) = staging::recover_replacements(&self.directory) {
            warn!(
                "could not recover a model replacement in {}: {error}",
                self.directory.display()
            );
        }
        let lock = staging::directory_lock(&self.directory);
        let _guard = lock.lock().unwrap_or_else(|error| error.into_inner());
        let Ok(entries) = std::fs::read_dir(&self.directory) else {
            return Vec::new();
        };
        entries
            .filter_map(Result::ok)
            // Symbolic links are not followed: a package is a real directory.
            .filter(|entry| entry.file_type().is_ok_and(|kind| kind.is_dir()))
            .filter_map(|entry| Some((entry.file_name().into_string().ok()?, entry.path())))
            .filter(|(name, _)| !name.starts_with('.') && !RESERVED_NAMES.contains(&name.as_str()))
            .collect()
    }

    /// Load `model` as the neural demosaic, on the GPU when possible.
    pub fn load_demosaicer(
        model: &InstalledModel,
        backend: Backend,
    ) -> Result<Arc<NeuralDemosaicer>, NeuralError> {
        match model.source {
            ModelSource::Rohditor => NeuralDemosaicer::load(&model.path, backend),
            ModelSource::Package(_) | ModelSource::Plugin(_) => {
                NeuralDemosaicer::load_package(&model.path, backend)
            }
        }
        .map(Arc::new)
    }

    /// Load `model` as an AI upscaler for `factor`.
    pub fn load_upscaler(
        model: &InstalledModel,
        factor: UpscaleFactor,
        backend: Backend,
    ) -> Result<Arc<Upscaler>, NeuralError> {
        Upscaler::load_package(&model.path, factor, backend).map(Arc::new)
    }
}

/// Open the package directory `path` named `id` as a registry model.
fn open_package(id: &str, path: &Path) -> Result<InstalledModel, String> {
    let package = ModelPackage::open(path).map_err(|error| error.to_string())?;
    let manifest = package.manifest();
    if manifest.id != id {
        return Err(format!(
            "the folder is named '{id}' but its config.json has the id '{}'",
            manifest.id
        ));
    }
    Ok(InstalledModel {
        id: id.to_owned(),
        role: role_of(manifest)?,
        path: path.to_owned(),
        source: ModelSource::Package(Box::new(manifest.clone())),
    })
}

/// The role a package serves, or why Rohditor cannot use it.
fn role_of(manifest: &ModelManifest) -> Result<ModelRole, String> {
    match &manifest.task {
        ModelTask::RawDenoise(spec) if spec.bayer.is_some() => Ok(ModelRole::Demosaic),
        ModelTask::RawDenoise(_) => Err(format!(
            "'{}' has no model_bayer variant; Rohditor only runs Bayer raw-denoise models",
            manifest.id
        )),
        ModelTask::Upscale(_) => Ok(ModelRole::Upscale),
        ModelTask::InteractiveMask(_) => Ok(ModelRole::InteractiveMask),
    }
}

/// The active neural demosaic model for a frontend's startup, or why the neural demosaic is
/// unavailable, said so that a settings UI can show it (each frontend adds how to install one).
/// `data_directory` is `None` when the frontend could not determine one. Inference runs on the
/// GPU when ONNX Runtime's WebGPU provider works, otherwise (or with `cpu_only` set) on the CPU.
pub fn load_installed(
    data_directory: Option<&Path>,
    settings: &AppSettings,
) -> Result<Arc<NeuralDemosaicer>, String> {
    load_installed_with_plugins(data_directory, settings, PluginModels::default())
}

/// Load the active neural demosaic including enabled plugin model packs.
pub fn load_installed_with_plugins(
    data_directory: Option<&Path>,
    settings: &AppSettings,
    plugins: PluginModels,
) -> Result<Arc<NeuralDemosaicer>, String> {
    let directory =
        data_directory.ok_or_else(|| "the Rohditor data directory is unknown".to_owned())?;
    let registry = ModelRegistry::new(directory).with_plugins(plugins);
    let Some(model) = registry.active(ModelRole::Demosaic, settings) else {
        info!(directory = %registry.directory().display(), "no neural demosaic model is installed");
        return Err("no model is installed".to_owned());
    };
    let backend = if settings.cpu_only() {
        Backend::Cpu
    } else {
        Backend::Gpu
    };
    ModelRegistry::load_demosaicer(&model, backend).map_err(|error| {
        warn!(%error, model = model.id, "neural model failed to load");
        error.to_string()
    })
}

/// Load the active AI upscale model for `factor`, or explain why none is available.
pub fn load_installed_upscaler(
    data_directory: Option<&Path>,
    settings: &AppSettings,
    factor: UpscaleFactor,
) -> Result<Arc<Upscaler>, String> {
    let directory =
        data_directory.ok_or_else(|| "the Rohditor data directory is unknown".to_owned())?;
    let registry = ModelRegistry::new(directory);
    let Some(model) = registry.active(ModelRole::Upscale, settings) else {
        return Err("no upscale model is installed".to_owned());
    };
    let backend = if settings.cpu_only() {
        Backend::Cpu
    } else {
        Backend::Gpu
    };
    ModelRegistry::load_upscaler(&model, factor, backend).map_err(|error| {
        warn!(%error, model = model.id, %factor, "upscale model failed to load");
        error.to_string()
    })
}
