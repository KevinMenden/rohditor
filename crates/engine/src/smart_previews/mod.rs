//! Keeping the **Smart preview** beside a RAW up to date, for the phone app.
//!
//! [`SmartPreviews`] checks and writes one; the command line runs it over a folder.
//! [`SmartPreviewWriter`] runs it in the background for the photos an interactive frontend opens
//! and edits.
//!
//! A photo has one smart preview, which follows the edit saved in its own sidecar, because that is
//! what the phone reads. **Virtual copies** share it.

mod writer;

use std::path::{Path, PathBuf};
use std::sync::Arc;

use rohditor_core::{
    CancellationToken, CpuPipeline, PipelineError, StartingWhiteBalance, starting_recipe,
    upstream_hash,
};
use rohditor_demosaic::DemosaicAlgorithm;
use rohditor_edit::EditRecipe;
use rohditor_raw::{RawDecoder, RawError, RawFrame};
use rohditor_sidecar::{PhotoId, SidecarError, load_recipe};
use rohditor_smartpreview::{
    SmartPreview, SmartPreviewError, encode_smart_preview, read_smart_preview_metadata,
    smart_preview_path, write_smart_preview_bytes,
};
use thiserror::Error;

pub use writer::SmartPreviewWriter;

/// Why a smart preview could not be brought up to date. An older file then stays.
#[derive(Debug, Error)]
pub enum RefreshError {
    #[error("{0} has no file name")]
    NoFileName(PathBuf),
    #[error("could not read the saved edit: {0}")]
    Recipe(#[from] SidecarError),
    #[error("could not decode the RAW: {0}")]
    Decode(#[from] RawError),
    #[error("could not develop the photo: {0}")]
    Develop(#[from] PipelineError),
    #[error(transparent)]
    File(#[from] SmartPreviewError),
}

/// Checks and writes smart previews with one demosaic, which is not part of a recipe.
pub struct SmartPreviews {
    pub pipeline: CpuPipeline,
    pub decoder: Arc<dyn RawDecoder>,
    pub demosaic: DemosaicAlgorithm,
}

impl SmartPreviews {
    /// Whether `raw_file` has a smart preview that matches its saved edit. One that cannot be read
    /// does not count.
    ///
    /// # Errors
    ///
    /// When the saved edit cannot be read.
    pub fn is_current(&self, raw_file: &Path) -> Result<bool, RefreshError> {
        let recipe = saved_recipe(raw_file)?;
        let expected = upstream_hash(&recipe, &self.pipeline.demosaic_key(self.demosaic));
        Ok(read_smart_preview_metadata(&destination(raw_file)?)
            .is_ok_and(|metadata| metadata.upstream_hash == expected))
    }

    /// Develop `raw_file` with its saved edit and write its smart preview, replacing an older one.
    /// `frame` is the decoded photo, when the caller has it already.
    ///
    /// The decoder cannot be interrupted, so a cancellation takes effect once the RAW is decoded.
    ///
    /// # Errors
    ///
    /// When the edit or the RAW cannot be read, the photo cannot be developed, the file cannot be
    /// written, or `cancellation` is triggered.
    pub fn write(
        &self,
        raw_file: &Path,
        frame: Option<Arc<RawFrame>>,
        cancellation: &CancellationToken,
    ) -> Result<(), RefreshError> {
        let preview = self.develop(raw_file, frame, cancellation)?;
        store(raw_file, &encode_smart_preview(&preview)?)
    }

    fn develop(
        &self,
        raw_file: &Path,
        frame: Option<Arc<RawFrame>>,
        cancellation: &CancellationToken,
    ) -> Result<SmartPreview, RefreshError> {
        let recipe = saved_recipe(raw_file)?;
        let frame = match frame {
            Some(frame) => frame,
            None => Arc::new(self.decoder.decode(raw_file)?),
        };
        Ok(self
            .pipeline
            .develop_smart_preview(&frame, &recipe, self.demosaic, cancellation)?)
    }
}

/// Write the encoded smart preview of `raw_file`.
fn store(raw_file: &Path, bytes: &[u8]) -> Result<(), RefreshError> {
    Ok(write_smart_preview_bytes(&destination(raw_file)?, bytes)?)
}

fn destination(raw_file: &Path) -> Result<PathBuf, RefreshError> {
    smart_preview_path(raw_file).ok_or_else(|| RefreshError::NoFileName(raw_file.to_owned()))
}

/// The photo's saved edit, or the one the phone shows an unedited photo with. That one leaves out
/// the automatic noise reduction an open photo may start with: it is in no sidecar, so with it the
/// phone would take the smart preview for an outdated one.
fn saved_recipe(raw_file: &Path) -> Result<EditRecipe, SidecarError> {
    let saved = load_recipe(&PhotoId::original(raw_file))?;
    Ok(saved.unwrap_or_else(|| starting_recipe(StartingWhiteBalance::AsShot, None)))
}

#[cfg(test)]
mod tests;
