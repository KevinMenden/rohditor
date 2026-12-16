//! Installing and removing models. Nothing replaces an installed model until the new one is
//! fully written and has loaded into ONNX Runtime, so a bad file never breaks a working model.

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use rohditor_neural::{
    Backend, BackendChoice, ModelFile, ModelPackage, ModelSource as NeuralModelSource,
    NeuralDemosaicer, OrtRunner, check_onnx_file,
};

use super::archive::{self, Limits};
use super::{
    InstalledModel, ModelRegistry, ModelRole, ModelSource, RESERVED_NAMES, ROHDITOR_DEMOSAIC,
    open_package,
};
use crate::storage;

/// Makes the names of staging and backup directories unique within the process.
static NEXT_SCRATCH: AtomicU64 = AtomicU64::new(0);

impl ModelRegistry {
    /// Install `source`: a `.dtmodel` package, or an `.onnx` file as Rohditor's own neural
    /// demosaic model. An installed model with the same id is replaced.
    pub fn install(&self, source: &Path) -> Result<InstalledModel, String> {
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
            )),
        }
    }

    /// Install `source` (for example `ml/runs/shippable/export/model.onnx`) as Rohditor's neural
    /// demosaic model. It must load into ONNX Runtime first, and is written atomically.
    fn install_rohditor_demosaic(&self, source: &Path) -> Result<InstalledModel, String> {
        let model = ModelFile::read(source).map_err(|error| error.to_string())?;
        OrtRunner::open(
            NeuralModelSource::Bytes(model.bytes()),
            BackendChoice::Exactly(Backend::Cpu),
            None,
        )
        .map_err(|error| format!("{} is not a usable model: {error}", source.display()))?;
        let path = self.rohditor_model_path(&ROHDITOR_DEMOSAIC);
        storage::write_transactionally(&path, model.bytes())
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
    ) -> Result<InstalledModel, String> {
        fs::create_dir_all(&self.directory)
            .map_err(|error| format!("could not create {}: {error}", self.directory.display()))?;
        let staging = Scratch::create(&self.directory, "import")?;
        let id = archive::extract(archive, &staging.0, limits)?;
        if RESERVED_NAMES.contains(&id.as_str()) {
            return Err(format!("'{id}' is reserved and cannot be a package id"));
        }
        let staged = staging.0.join(&id);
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
    pub fn remove(&self, id: &str) -> Result<PathBuf, String> {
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
        let trash = scratch_path(&self.directory, "removed");
        fs::rename(&path, &trash)
            .map_err(|error| format!("could not remove {}: {error}", path.display()))?;
        let _ = fs::remove_dir_all(&trash);
        Ok(path)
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

/// Move `staged` to `target`, replacing what is there. The old directory is moved aside first and
/// put back if the move fails, so `target` is always either the old or the new package.
pub(super) fn replace_directory(staged: &Path, target: &Path) -> Result<(), String> {
    let failed = |error| format!("could not install to {}: {error}", target.display());
    if fs::symlink_metadata(target).is_err() {
        return fs::rename(staged, target).map_err(failed);
    }
    let parent = target.parent().unwrap_or(target);
    let backup = scratch_path(parent, "replaced");
    fs::rename(target, &backup).map_err(failed)?;
    if let Err(error) = fs::rename(staged, target) {
        let _ = fs::rename(&backup, target);
        return Err(failed(error));
    }
    // A leftover backup is a hidden directory, which the registry never lists.
    let _ = fs::remove_dir_all(&backup);
    Ok(())
}

/// A unique hidden path in `directory`, which the registry never lists.
pub(super) fn scratch_path(directory: &Path, purpose: &str) -> PathBuf {
    let sequence = NEXT_SCRATCH.fetch_add(1, Ordering::Relaxed);
    directory.join(format!(".{purpose}-{}-{sequence}", std::process::id()))
}

/// A hidden staging directory, removed with whatever is left in it when dropped.
pub(super) struct Scratch(PathBuf);

impl Scratch {
    pub(super) fn path(&self) -> &Path {
        &self.0
    }

    pub(super) fn create(directory: &Path, purpose: &str) -> Result<Self, String> {
        let path = scratch_path(directory, purpose);
        fs::create_dir(&path)
            .map_err(|error| format!("could not create {}: {error}", path.display()))?;
        Ok(Self(path))
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}
