//! Thumbnails that show a photo's edit.

use std::path::Path;
use std::sync::Arc;

use image::RgbImage;
use rohditor_catalog::{EditFingerprint, Thumbnail, ThumbnailOptions};
use rohditor_core::{CancellationToken, CpuPipeline, PipelineError, thumbnail_recipe};
use rohditor_edit::EditRecipe;
use rohditor_raw::{RawDecoder, RawError};
use sha2::{Digest, Sha256};
use thiserror::Error;

use crate::luts::LutLibrary;
use crate::pipeline::session_pipeline;

#[derive(Debug, Error)]
pub(super) enum EditedThumbnailError {
    #[error("the render was cancelled")]
    Cancelled,
    #[error("could not decode the RAW: {0}")]
    Decode(#[from] RawError),
    #[error("could not develop the photo: {0}")]
    Develop(PipelineError),
    #[error("could not encode the thumbnail: {0}")]
    Encode(#[from] image::ImageError),
    #[error("could not identify the edit: {0}")]
    Identify(#[from] serde_json::Error),
}

impl From<PipelineError> for EditedThumbnailError {
    fn from(error: PipelineError) -> Self {
        match error {
            PipelineError::Cancelled => Self::Cancelled,
            error => Self::Develop(error),
        }
    }
}

/// Identifies the thumbnail `recipe` gives, with its LUT or, when that is not installed, without.
fn fingerprint(recipe: &EditRecipe, with_lut: bool) -> Result<EditFingerprint, serde_json::Error> {
    let recipe = serde_json::to_vec(&thumbnail_recipe(recipe))?;
    let mut hash = Sha256::new();
    hash.update(env!("CARGO_PKG_VERSION"));
    hash.update([0]);
    hash.update(recipe);
    if with_lut {
        hash.update([0]);
    }
    Ok(EditFingerprint::new(format!("{:x}", hash.finalize())))
}

/// Renders edited photos at thumbnail size on the CPU.
pub(super) struct EditedThumbnails {
    decoder: Arc<dyn RawDecoder>,
    /// Built for the first edited photo, because it loads the lens database.
    pipeline: Option<CpuPipeline>,
    luts: LutLibrary,
}

impl EditedThumbnails {
    pub fn new(decoder: Arc<dyn RawDecoder>, luts: LutLibrary) -> Self {
        Self {
            decoder,
            pipeline: None,
            luts,
        }
    }

    /// Identifies the thumbnail `recipe` gives. Edits that cannot be seen in a thumbnail do not
    /// change it; a new version of Rohditor does, since it may render differently, and so does
    /// installing or removing the LUT of `recipe`.
    pub fn fingerprint(&self, recipe: &EditRecipe) -> Result<EditFingerprint, serde_json::Error> {
        fingerprint(recipe, self.luts.applies_to(recipe))
    }

    /// The thumbnail of `path` with `recipe`, its capture date, and what identifies it: the LUT
    /// may have been installed or removed since [`Self::fingerprint`] was asked.
    ///
    /// The decoder cannot be interrupted, so a cancellation takes effect once the RAW is decoded.
    pub fn render(
        &mut self,
        path: &Path,
        recipe: &EditRecipe,
        options: ThumbnailOptions,
        cancellation: &CancellationToken,
    ) -> Result<(Thumbnail, Option<String>, EditFingerprint), EditedThumbnailError> {
        let frame = self.decoder.decode(path)?;
        let pipeline = self.pipeline.get_or_insert_with(|| session_pipeline(None));
        let (luts, _) = self.luts.load_for(recipe);
        let edit = fingerprint(recipe, luts.active(recipe).is_some())?;
        let pipeline = pipeline.clone().with_luts(luts);
        let long_edge = options.max_long_edge() as usize;
        let rendered = pipeline.render_thumbnail(&frame, recipe, long_edge, cancellation)?;
        let (width, height) = (rendered.width() as u32, rendered.height() as u32);
        let image = RgbImage::from_raw(width, height, rendered.into_data())
            .expect("a rendered display image is tightly packed");
        let thumbnail = Thumbnail::encode(&image, options)?;
        let captured_at = frame.info.capture.captured_at.clone();
        Ok((thumbnail, captured_at, edit))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_visible_edits_change_the_fingerprint() {
        let original = EditRecipe::default();
        let of = |recipe: &EditRecipe| fingerprint(recipe, false).expect("fingerprint");
        let mut edited = original.clone();
        edited.noise_reduction.luminance = 0.5;
        edited.demosaic = Some(rohditor_edit::DemosaicMethod::Rcd);
        assert_eq!(of(&edited), of(&original));
        edited.light.exposure_ev = 1.0;
        assert_ne!(of(&edited), of(&original));
        edited.light.exposure_ev = 0.0;
        assert_eq!(of(&edited), of(&original));
    }
}
