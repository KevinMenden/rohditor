//! Keeping the **Smart preview** beside a RAW up to date, for the phone app.
//!
//! [`SmartPreviews`] checks and writes one; the command line runs it over a folder.
//! [`SmartPreviewWriter`] runs it in the background for the photos an interactive frontend opens
//! and edits, renews the outdated ones of a folder, and writes all of a folder and its subfolders
//! when the user asks for that ([`FolderRun`]).
//!
//! The LUTs of those photos are copied beside them too (**Shared LUTs**), because the phone has no
//! other way to get them.
//!
//! A photo has one smart preview, which follows the edit saved in its own sidecar, because that is
//! what the phone reads. **Virtual copies** share it.

mod folder_run;
mod writer;

use std::path::{Path, PathBuf};
use std::sync::Arc;

use rohditor_core::{
    CancellationToken, CpuPipeline, PipelineError, RenderOptions, unedited_recipe, upstream_hash,
    with_default_noise_reduction,
};
use rohditor_edit::EditRecipe;
use rohditor_raw::{RawDecoder, RawError, RawFrame};
use rohditor_sidecar::marks::PickFlag;
use rohditor_sidecar::{PhotoId, SidecarError, list_copies, load_marks, load_recipe};
use rohditor_smartpreview::{
    FORMAT_VERSION, SMART_PREVIEW_SUFFIX, SmartPreview, SmartPreviewError, encode_smart_preview,
    read_smart_preview_metadata, smart_preview_path, write_smart_preview_bytes,
};
use thiserror::Error;

use crate::luts::LutLibrary;
use crate::noise_cache::{NoiseCache, noise_profile};

pub use folder_run::{FolderEvent, FolderPhotos, FolderRun, FolderSummary, photos_below};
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
    #[error("could not copy the LUT \"{name}\": {reason}")]
    Lut { name: String, reason: String },
    #[error(transparent)]
    File(#[from] SmartPreviewError),
    #[error("it stopped unexpectedly")]
    Panicked,
}

/// Checks and writes smart previews with settings that are not part of a recipe.
pub struct SmartPreviews {
    pub pipeline: CpuPipeline,
    pub decoder: Arc<dyn RawDecoder>,
    /// The editor's options. Only the demosaic changes the file, for a photo whose edit names no
    /// method; the rest finds the photo's estimate
    /// in the noise cache.
    pub render_options: RenderOptions,
    /// Whether a photo without a saved edit starts with automatic noise reduction, as in the editor.
    pub automatic_noise_reduction: bool,
    pub noise_cache: Option<NoiseCache>,
    /// Where the LUTs of the photos come from.
    pub luts: LutLibrary,
}

impl SmartPreviews {
    /// Copy the LUTs that the saved edits of `raw_file` and its **Virtual copies** apply beside it,
    /// unless they are there. LUTs that are not installed and sidecars that cannot be read are left
    /// out.
    ///
    /// # Errors
    ///
    /// The first failure, when a LUT cannot be read or copied. The others are copied all the same.
    pub fn share_luts(&self, raw_file: &Path) -> Result<(), RefreshError> {
        let folder = raw_file.parent().unwrap_or(Path::new(""));
        let photos = std::iter::once(PhotoId::original(raw_file)).chain(list_copies(raw_file));
        let mut result = Ok(());
        for photo in photos {
            let recipe = load_recipe(&photo).ok().flatten();
            let Some(look) = recipe.and_then(|recipe| recipe.lut) else {
                continue;
            };
            if look.is_active() {
                let shared = self.luts.open().share(&look, folder);
                result = result.and(shared.map_err(|reason| RefreshError::Lut {
                    name: look.name,
                    reason,
                }));
            }
        }
        result
    }

    /// Whether `raw_file` has a smart preview that matches its saved edit. One that cannot be read
    /// does not count.
    ///
    /// # Errors
    ///
    /// When the saved edit cannot be read.
    pub fn is_current(&self, raw_file: &Path) -> Result<bool, RefreshError> {
        let saved = saved_recipe(raw_file)?;
        let Ok(metadata) = read_smart_preview_metadata(&destination(raw_file)?) else {
            return Ok(false);
        };
        let recipe = match saved {
            Some(recipe) => recipe,
            // Written for an edit, or with the other setting.
            None if metadata.starting_chroma.is_some() != self.automatic_noise_reduction => {
                return Ok(false);
            }
            None => unedited_recipe(metadata.starting_chroma),
        };
        // Without a model this is the method that takes the place of the neural one, so the file is
        // not written again on every open, only once there is a model.
        let options = self.pipeline.options_for(&recipe, self.render_options);
        let expected = upstream_hash(
            &recipe,
            &self.pipeline.demosaic_key(&recipe, options.demosaic),
        );
        Ok(metadata.upstream_hash == expected)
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
        let saved = saved_recipe(raw_file)?;
        let frame = match frame {
            Some(frame) => frame,
            None => Arc::new(self.decoder.decode(raw_file)?),
        };
        let starting_chroma = (saved.is_none() && self.automatic_noise_reduction)
            .then(|| self.automatic_chroma(raw_file, &frame));
        let recipe = saved.unwrap_or_else(|| unedited_recipe(starting_chroma));
        let preview = (self.pipeline).develop_smart_preview(
            &frame,
            &recipe,
            self.render_options.demosaic,
            cancellation,
        )?;
        Ok(preview.with_starting_chroma(starting_chroma))
    }

    /// The color noise reduction that the editor starts this photo with.
    fn automatic_chroma(&self, raw_file: &Path, frame: &RawFrame) -> f32 {
        let cache = self.noise_cache.as_ref();
        let profile = noise_profile(cache, &self.pipeline, raw_file, frame, self.render_options);
        with_default_noise_reduction(EditRecipe::default(), profile.as_ref())
            .noise_reduction
            .chroma
    }
}

/// Whether culling dropped the photo. Writing the smart previews of a whole folder leaves those out.
/// Its **Virtual copies** do not count: the smart preview belongs to the photo itself.
#[must_use]
pub fn is_rejected(raw_file: &Path) -> bool {
    load_marks(&PhotoId::original(raw_file)).is_ok_and(|marks| marks.flag == PickFlag::Rejected)
}

/// Write the encoded smart preview of `raw_file`.
fn store(raw_file: &Path, bytes: &[u8]) -> Result<(), RefreshError> {
    Ok(write_smart_preview_bytes(&destination(raw_file)?, bytes)?)
}

/// The RAW files in `folder` whose smart preview the phone cannot show or calls out of date, by name.
///
/// Unlike [`SmartPreviews::is_current`], this ignores the editor's settings: a changed demosaic
/// alone is no reason to write a whole folder again. Left out are smart previews without their RAW,
/// those of a newer format, and photos whose saved edit cannot be read.
fn outdated_in(folder: &Path) -> std::io::Result<Vec<PathBuf>> {
    let mut outdated = Vec::new();
    for entry in std::fs::read_dir(folder)? {
        let name = entry?.file_name();
        // Hidden ones are left behind by an interrupted write.
        let raw_name = (name.to_str())
            .filter(|name| !name.starts_with('.'))
            .and_then(|name| name.strip_suffix(SMART_PREVIEW_SUFFIX));
        if let Some(raw_name) = raw_name {
            let raw_file = folder.join(raw_name);
            if raw_file.is_file() && is_outdated(&raw_file, &folder.join(&name)) {
                outdated.push(raw_file);
            }
        }
    }
    outdated.sort();
    Ok(outdated)
}

/// Whether the phone cannot show the `smart_preview` of `raw_file`, or calls it out of date.
fn is_outdated(raw_file: &Path, smart_preview: &Path) -> bool {
    let metadata = match read_smart_preview_metadata(smart_preview) {
        Ok(metadata) => metadata,
        Err(SmartPreviewError::UnsupportedVersion { found }) => return found < FORMAT_VERSION,
        // It may be fine once it can be read.
        Err(SmartPreviewError::Io { .. }) => return false,
        Err(_) => return true,
    };
    saved_recipe(raw_file).is_ok_and(|saved| {
        let recipe = saved.unwrap_or_else(|| unedited_recipe(metadata.starting_chroma));
        upstream_hash(&recipe, &metadata.demosaic) != metadata.upstream_hash
    })
}

fn destination(raw_file: &Path) -> Result<PathBuf, RefreshError> {
    smart_preview_path(raw_file).ok_or_else(|| RefreshError::NoFileName(raw_file.to_owned()))
}

fn saved_recipe(raw_file: &Path) -> Result<Option<EditRecipe>, SidecarError> {
    load_recipe(&PhotoId::original(raw_file))
}

#[cfg(test)]
mod tests;
