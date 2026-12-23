//! Downloading the models Rohditor offers (the Subject and Sky mask models and the default
//! upscale model).
//! Nothing is fetched unless a frontend asks for it (the desktop app has a Download button in its
//! settings); there is no download on first use.
//!
//! Every downloadable model is pinned to a fixed URL and SHA-256. The file is streamed into a
//! hidden scratch location in the models directory, checked against the checksum and loaded into
//! ONNX Runtime, and only then renamed to its place, so an interrupted, cancelled or wrong
//! download never replaces or half-writes a model. A model that is a package (the upscale
//! model) is downloaded as its ONNX file; Rohditor adds the package's `config.json`.

use std::fs::{self, File};
use std::io::{self, Read, Write};
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use rohditor_neural::{CONFIG_FILE_NAME, check_onnx_file};
use sha2::{Digest, Sha256};

use crate::staging::{Scratch, replace_directory, scratch_path};

use super::install::check_loads;
use super::{
    InstalledModel, ModelLifecycleError, ModelRegistry, ModelRole, ModelSource, ROHDITOR_MODELS,
    open_package,
};

/// One model that can be downloaded, pinned to a URL and checksum.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ModelDownload {
    /// The role the model serves.
    pub role: ModelRole,
    /// Where the file installs: one of Rohditor's own single-file models, or a package.
    pub install: DownloadInstall,
    pub url: &'static str,
    /// The file's SHA-256, as lowercase hex.
    pub sha256: &'static str,
    /// The file's size in bytes, shown before the download starts. A response more than twice
    /// as large is cut off.
    pub size: u64,
}

/// How a downloaded file becomes an installed model.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DownloadInstall {
    /// Rohditor's own single-file model for the role (`ROHDITOR_MODELS`).
    Single,
    /// A package directory `<models>/<id>/`: the file as `file`, next to `config.json`.
    Package(DownloadPackage),
}

/// The package a downloaded ONNX file is installed in.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DownloadPackage {
    /// The package id, which is also its directory name.
    pub id: &'static str,
    /// The name shown to the user.
    pub name: &'static str,
    /// The ONNX file's name in the package, as `config.json` expects it.
    pub file: &'static str,
    /// The package's `config.json`.
    pub config: &'static str,
}

/// The Subject model: BiRefNet_lite, exported to ONNX by `ml/rohditor_ml/masks` and attached to
/// the `models-1` release of this repository (`ml/masks.md`, "Publishing the Subject model").
const SUBJECT: ModelDownload = ModelDownload {
    role: ModelRole::SubjectMask,
    install: DownloadInstall::Single,
    url: "https://github.com/KevinMenden/rohditor/releases/download/models-1/birefnet-lite.onnx",
    sha256: "1f80ef4d08a706ec2c1934df8e4ae27ba5252c266078e59a431bb570f8bfc7c3",
    size: 188_338_559,
};

/// The Sky model: skyseg (U²-Net), published upstream as ONNX at a fixed revision
/// (`ml/rohditor_ml/masks/models.py`).
const SKY: ModelDownload = ModelDownload {
    role: ModelRole::SkyMask,
    install: DownloadInstall::Single,
    url: "https://huggingface.co/JianyuanWang/skyseg/resolve/\
          3ba8c6df1d9ba9ff26f637c7ba9568ac11a9aa7f/skyseg.onnx",
    sha256: "ab9c34c64c3d821220a2886a4a06da4642ffa14d5b30e8d5339056a089aa1d39",
    size: 176_000_000,
};

/// The default upscale model: Real-ESRGAN `realesr-general-x4v3`, converted to ONNX by
/// `ml/rohditor_ml/upscale` and attached to a `models-<n>` release of this repository
/// (`ml/upscale.md`).
const UPSCALE: ModelDownload = ModelDownload {
    role: ModelRole::Upscale,
    install: DownloadInstall::Package(DownloadPackage {
        id: "rohditor-realesrgan-general-x4v3",
        name: "Real-ESRGAN general x4v3",
        file: "model_x4.onnx",
        config: include_str!("packages/realesrgan-general-x4v3.json"),
    }),
    url: "https://github.com/KevinMenden/rohditor/releases/download/models-2/\
          realesrgan-general-x4v3.onnx",
    sha256: "89ccb17ae5f9028461953d440c1dc15fb9767bfcaf584d554d545623e3ea25b7",
    size: 4_858_998,
};

/// The models the app can download.
pub const MODEL_DOWNLOADS: [ModelDownload; 3] = [SUBJECT, SKY, UPSCALE];

impl ModelDownload {
    /// The download for Rohditor's own model for `role`, if there is one.
    #[must_use]
    pub fn for_role(role: ModelRole) -> Option<&'static Self> {
        MODEL_DOWNLOADS
            .iter()
            .find(|download| download.role == role)
    }

    /// The name of the model it installs.
    #[must_use]
    pub fn name(&self) -> &'static str {
        match &self.install {
            DownloadInstall::Package(package) => package.name,
            DownloadInstall::Single => ROHDITOR_MODELS
                .iter()
                .find(|model| model.role == self.role)
                .map_or("Rohditor model", |model| model.name),
        }
    }

    /// The host it downloads from, to tell the user where the file comes from.
    #[must_use]
    pub fn host(&self) -> &'static str {
        let after_scheme = self
            .url
            .split_once("://")
            .map_or(self.url, |(_, rest)| rest);
        after_scheme.split('/').next().unwrap_or(after_scheme)
    }
}

/// How far a download is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DownloadProgress {
    pub received: u64,
    /// The size the server announced, otherwise the pinned size.
    pub total: u64,
}

/// Why a download did not install a model.
#[derive(Debug, Clone, PartialEq, thiserror::Error)]
pub enum DownloadError {
    #[error("the download was cancelled")]
    Cancelled,
    #[error("{0}")]
    Failed(ModelLifecycleError),
    /// The package is active, but backup cleanup or recovery needs attention.
    #[error("{error}")]
    Committed {
        model: InstalledModel,
        error: ModelLifecycleError,
    },
}

/// Bytes read from the network between progress reports and cancellation checks.
const CHUNK: usize = 256 * 1024;

impl ModelRegistry {
    /// Download `download` and install it as the model for its role, replacing an installed
    /// one. This blocks until the file is installed, so run it on a background thread.
    /// `progress` is called after every chunk; setting `cancel` stops the download after the
    /// chunk being read, or the install before the file is moved into place.
    pub fn download(
        &self,
        download: &ModelDownload,
        cancel: &AtomicBool,
        progress: &mut dyn FnMut(DownloadProgress),
    ) -> Result<InstalledModel, DownloadError> {
        fs::create_dir_all(&self.directory).map_err(|error| {
            failed(format!(
                "could not create {}: {error}",
                self.directory.display()
            ))
        })?;
        match &download.install {
            DownloadInstall::Single => self.download_single(download, cancel, progress),
            DownloadInstall::Package(package) => {
                self.download_package(download, package, cancel, progress)
            }
        }
    }

    /// Download Rohditor's own single-file model for `download.role`.
    fn download_single(
        &self,
        download: &ModelDownload,
        cancel: &AtomicBool,
        progress: &mut dyn FnMut(DownloadProgress),
    ) -> Result<InstalledModel, DownloadError> {
        let model = ROHDITOR_MODELS
            .iter()
            .find(|model| model.role == download.role)
            .ok_or_else(|| {
                DownloadError::Failed(format!("Rohditor has no own {} model", download.role).into())
            })?;
        let target = self.rohditor_model_path(model);
        let scratch = ScratchFile(scratch_path(&self.directory, "download"));
        fetch(download, &scratch.0, cancel, progress)?;
        cancelled(cancel)?;
        check_loads_onnx(download, &scratch.0)?;
        // Loading takes a moment; a cancel during it still installs nothing.
        cancelled(cancel)?;
        let parent = target.parent().unwrap_or(&self.directory);
        fs::create_dir_all(parent)
            .and_then(|()| fs::rename(&scratch.0, &target))
            .map_err(|error| {
                failed(format!(
                    "could not install to {}: {error}",
                    target.display()
                ))
            })?;
        Ok(InstalledModel {
            id: model.id.to_owned(),
            role: model.role,
            path: target,
            source: ModelSource::Rohditor,
        })
    }

    /// Download the ONNX file of `package` into a staging directory next to its `config.json`,
    /// and move the directory into place once the package opens and its model loads.
    fn download_package(
        &self,
        download: &ModelDownload,
        package: &DownloadPackage,
        cancel: &AtomicBool,
        progress: &mut dyn FnMut(DownloadProgress),
    ) -> Result<InstalledModel, DownloadError> {
        let staging = Scratch::create(&self.directory, "download").map_err(failed)?;
        let staged = staging.path().join(package.id);
        let write_failed = |error: io::Error| failed(format!("could not stage the model: {error}"));
        fs::create_dir(&staged).map_err(write_failed)?;
        fs::write(staged.join(CONFIG_FILE_NAME), package.config).map_err(write_failed)?;
        fetch(download, &staged.join(package.file), cancel, progress)?;
        cancelled(cancel)?;
        let model = open_package(package.id, &staged).map_err(failed)?;
        check_loads(&model).map_err(failed)?;
        cancelled(cancel)?;
        let target = self.directory.join(package.id);
        if let Err(error) = replace_directory(&staged, &target) {
            let installed = InstalledModel {
                path: target,
                ..model
            };
            return Err(if error.committed {
                DownloadError::Committed {
                    model: installed,
                    error: error.into(),
                }
            } else {
                DownloadError::Failed(error.into())
            });
        }
        Ok(InstalledModel {
            path: target,
            ..model
        })
    }
}

/// Check that ONNX Runtime accepts the downloaded `file`.
fn check_loads_onnx(download: &ModelDownload, file: &Path) -> Result<(), DownloadError> {
    check_onnx_file(file).map_err(|error| {
        failed(format!(
            "the downloaded {} model does not load: {error}",
            download.role
        ))
    })
}

/// Stream `download` into `path`, hashing it on the way, and check the checksum.
fn fetch(
    download: &ModelDownload,
    path: &Path,
    cancel: &AtomicBool,
    progress: &mut dyn FnMut(DownloadProgress),
) -> Result<(), DownloadError> {
    let network =
        |error: ureq::Error| failed(format!("could not download {}: {error}", download.url));
    let agent: ureq::Agent = ureq::Agent::config_builder()
        .timeout_connect(Some(Duration::from_secs(30)))
        .timeout_recv_response(Some(Duration::from_secs(60)))
        // A stalled connection fails instead of blocking the thread, and so a cancel, forever.
        .timeout_per_read(Some(Duration::from_secs(30)))
        .build()
        .into();
    let response = agent.get(download.url).call().map_err(network)?;
    let body = response.into_body();
    let total = body.content_length().unwrap_or(download.size);
    let limit = download.size.saturating_mul(2);
    if total > limit {
        return Err(failed(format!(
            "{} is {total} bytes, far more than the expected {}",
            download.url, download.size
        )));
    }
    let mut reader = body.into_with_config().limit(limit).reader();
    let write_failed =
        |error: io::Error| failed(format!("could not write {}: {error}", path.display()));
    let mut file = File::create_new(path).map_err(write_failed)?;
    let mut hasher = Sha256::new();
    let mut buffer = vec![0; CHUNK];
    let mut received = 0_u64;
    loop {
        cancelled(cancel)?;
        let read = reader
            .read(&mut buffer)
            .map_err(|error| failed(format!("the download of {} failed: {error}", download.url)))?;
        if read == 0 {
            break;
        }
        let chunk = &buffer[..read];
        hasher.update(chunk);
        file.write_all(chunk).map_err(write_failed)?;
        received += read as u64;
        progress(DownloadProgress {
            received,
            total: total.max(received),
        });
    }
    file.sync_all().map_err(write_failed)?;
    let actual = hex(&hasher.finalize());
    if actual != download.sha256 {
        return Err(failed(format!(
            "the download of {} is damaged or changed: its SHA-256 is {actual}, not {}",
            download.url, download.sha256
        )));
    }
    Ok(())
}

/// `Err(Cancelled)` once `cancel` is set.
fn cancelled(cancel: &AtomicBool) -> Result<(), DownloadError> {
    if cancel.load(Ordering::Relaxed) {
        Err(DownloadError::Cancelled)
    } else {
        Ok(())
    }
}

fn failed(message: String) -> DownloadError {
    DownloadError::Failed(message.into())
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}

/// A download's scratch file, removed when dropped unless it was renamed into place.
struct ScratchFile(std::path::PathBuf);

impl Drop for ScratchFile {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.0);
    }
}

#[cfg(test)]
#[path = "download_tests.rs"]
mod tests;
