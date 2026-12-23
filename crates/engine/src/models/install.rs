//! Installing and removing models. Nothing replaces an installed model until the new one is
//! fully written and has loaded into ONNX Runtime, so a bad file never breaks a working model.

use std::fs;
use std::path::{Path, PathBuf};

use rohditor_neural::{
    Backend, BackendChoice, ModelFile, ModelPackage, ModelSource as NeuralModelSource,
    NeuralDemosaicer, OrtRunner, check_onnx_file,
};

use crate::staging::{Scratch, StagingError, remove_directory, replace_directory};

use super::archive::{self, Limits};
use super::{
    InstalledModel, ModelRegistry, ModelRole, ModelSource, RESERVED_NAMES, ROHDITOR_DEMOSAIC,
    open_package,
};

/// A model lifecycle error and whether the requested filesystem change definitely committed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ModelLifecycleError {
    pub message: String,
    pub committed: bool,
    /// The previous state may have changed and should be reloaded by an interactive caller.
    pub changed: bool,
}

impl std::fmt::Display for ModelLifecycleError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str(&self.message)
    }
}

impl std::error::Error for ModelLifecycleError {}

impl std::ops::Deref for ModelLifecycleError {
    type Target = str;

    fn deref(&self) -> &Self::Target {
        &self.message
    }
}

impl From<String> for ModelLifecycleError {
    fn from(message: String) -> Self {
        Self {
            message,
            committed: false,
            changed: false,
        }
    }
}

impl From<StagingError> for ModelLifecycleError {
    fn from(error: StagingError) -> Self {
        Self {
            message: error.message,
            committed: error.committed,
            changed: error.changed,
        }
    }
}

impl ModelRegistry {
    /// Install `source`: a `.dtmodel` package, or an `.onnx` file as Rohditor's own neural
    /// demosaic model. An installed model with the same id is replaced.
    pub fn install(&self, source: &Path) -> Result<InstalledModel, ModelLifecycleError> {
        let extension = source
            .extension()
            .and_then(|extension| extension.to_str())
            .map(str::to_ascii_lowercase);
        match extension.as_deref() {
            Some("dtmodel") => self.install_package(source, Limits::DEFAULT),
            Some("onnx") => self.install_rohditor_demosaic(source),
            _ => Err(format!(
                "{} is neither a .dtmodel package nor an .onnx model",
                source.display()
            )
            .into()),
        }
    }

    /// Install `source` (for example `ml/runs/shippable/export/model.onnx`) as Rohditor's neural
    /// demosaic model. It must load into ONNX Runtime first, and is written atomically.
    fn install_rohditor_demosaic(
        &self,
        source: &Path,
    ) -> Result<InstalledModel, ModelLifecycleError> {
        let model = ModelFile::read(source).map_err(|error| error.to_string())?;
        OrtRunner::open(
            NeuralModelSource::Bytes(model.bytes()),
            BackendChoice::Exactly(Backend::Cpu),
            None,
        )
        .map_err(|error| format!("{} is not a usable model: {error}", source.display()))?;
        let path = self.rohditor_model_path(&ROHDITOR_DEMOSAIC);
        rohditor_sidecar::write_transactionally(&path, model.bytes())
            .map_err(|error| format!("could not write {}: {error}", path.display()))?;
        Ok(InstalledModel {
            id: ROHDITOR_DEMOSAIC.id.to_owned(),
            role: ModelRole::Demosaic,
            path,
            source: ModelSource::Rohditor,
        })
    }

    /// Unpack `archive` into a staging directory beside the installed models, validate it, and
    /// move it into place as `<models>/<id>`.
    pub(super) fn install_package(
        &self,
        archive: &Path,
        limits: Limits,
    ) -> Result<InstalledModel, ModelLifecycleError> {
        fs::create_dir_all(&self.directory)
            .map_err(|error| format!("could not create {}: {error}", self.directory.display()))?;
        let staging = Scratch::create(&self.directory, "import")?;
        let id = archive::extract(archive, staging.path(), limits)?;
        if RESERVED_NAMES.contains(&id.as_str()) {
            return Err(format!("'{id}' is reserved and cannot be a package id").into());
        }
        let staged = staging.path().join(&id);
        let model = open_package(&id, &staged)?;
        check_loads(&model)?;
        let target = self.directory.join(&id);
        replace_directory(&staged, &target)?;
        Ok(InstalledModel {
            path: target,
            ..model
        })
    }

    /// Remove the model or broken package `id`; returns where it was.
    pub fn remove(&self, id: &str) -> Result<PathBuf, ModelLifecycleError> {
        let listing = self.list();
        if let Some(model) = listing.models.iter().find(|model| model.id == id)
            && model.source == ModelSource::Rohditor
        {
            fs::remove_file(&model.path)
                .map_err(|error| format!("could not remove {}: {error}", model.path.display()))?;
            return Ok(model.path.clone());
        }
        let path = listing
            .models
            .iter()
            .map(|model| (&model.id, &model.path))
            .chain(
                listing
                    .broken
                    .iter()
                    .map(|broken| (&broken.id, &broken.path)),
            )
            .find(|(model, _)| *model == id)
            .map(|(_, path)| path.clone())
            .ok_or_else(|| format!("no model '{id}' is installed"))?;
        // Moved aside first, so a half-deleted package is never listed.
        Ok(remove_directory(&path)?)
    }
}

/// Check that ONNX Runtime accepts the package's models. A demosaic package is loaded the way it
/// will run, which also checks its tensor layout.
pub(super) fn check_loads(model: &InstalledModel) -> Result<(), String> {
    let unusable = |error| format!("'{}' is not a usable model: {error}", model.id);
    if model.role == ModelRole::Demosaic {
        return NeuralDemosaicer::load_package(&model.path, Backend::Cpu)
            .map(drop)
            .map_err(unusable);
    }
    let package = ModelPackage::open(&model.path).map_err(unusable)?;
    for file in package.manifest().task.onnx_files() {
        let path = package.file_path(file).map_err(unusable)?;
        check_onnx_file(&path).map_err(unusable)?;
    }
    Ok(())
}
