//! One merge from the photos to the saved DNG, free of threads so tests can drive it.

use std::path::{Path, PathBuf};

use rohditor_core::{
    CpuPipeline, estimate_noise_profile, noise_estimate_options, with_default_noise_reduction,
    write_dng_file,
};
use rohditor_edit::EditRecipe;
use rohditor_merge::IsCancelled;
use rohditor_raw::{RawDecoder, RawFrame};
use rohditor_sidecar::PhotoId;

use super::burst::{BurstFiles, free_merged_path, middle_exposure};
use super::{MergeMode, MergeOutcome, MergePhotosError, MergeRequest, MergeStep};

/// Merges the photos of `request` and saves the result beside its base photo.
pub(super) fn run(
    request: &MergeRequest,
    decoder: &dyn RawDecoder,
    pipeline: impl FnOnce() -> CpuPipeline,
    is_cancelled: IsCancelled,
    progress: &mut dyn FnMut(MergeStep),
) -> Result<MergeOutcome, MergePhotosError> {
    let photos: Vec<PathBuf> = (request.photos.iter())
        .map(|photo| photo.path().to_owned())
        .collect();
    let burst = BurstFiles {
        decoder,
        photos: &photos,
        is_cancelled,
    };
    // The photos of a bracket, the darkest first.
    let order = match request.mode {
        MergeMode::LessNoise(_) => {
            burst.check(request.base.unwrap_or(0))?;
            Vec::new()
        }
        MergeMode::Hdr => burst.check_bracket(request.base.unwrap_or(0))?,
    };
    let base = match (request.base, request.mode) {
        (Some(base), _) => base,
        (None, MergeMode::LessNoise(_)) => burst.sharpest(progress)?,
        (None, MergeMode::Hdr) => middle_exposure(&order),
    };
    // Edits that cannot be read stop the merge before the slow part.
    let recipe = rohditor_sidecar::load_recipe(&request.photos[base])
        .map_err(MergePhotosError::BaseEdits)?;
    // The merged photo shows the base's moment, so the base's preview stands for it.
    let preview = decoder.embedded_preview(&photos[base])?;

    let merged = match request.mode {
        MergeMode::LessNoise(strength) => burst.merge(base, strength, progress)?,
        MergeMode::Hdr => burst.merge_hdr(base, &order, progress)?,
    };
    progress(MergeStep::Saving);
    let recipe = recipe.map(|recipe| with_estimated_noise(recipe, &merged, &pipeline(), request));
    burst.checkpoint()?;
    let path = free_merged_path(&photos[base])?;
    write_dng_file(&path, &merged, preview.as_ref(), false)?;
    let edits_error = recipe.and_then(|recipe| save_edits(&path, &recipe));
    Ok(MergeOutcome::Merged { path, edits_error })
}

/// The base photo's edits with the noise reduction that the merged photo, which has less noise,
/// starts from.
fn with_estimated_noise(
    recipe: EditRecipe,
    merged: &RawFrame,
    pipeline: &CpuPipeline,
    request: &MergeRequest,
) -> EditRecipe {
    // The merged photo keeps the demosaic method of its base.
    let options = noise_estimate_options(pipeline.options_for(&recipe, request.render_options));
    let profile = estimate_noise_profile(pipeline, merged, &EditRecipe::default(), options)
        .unwrap_or_else(|error| {
            tracing::warn!(%error, "noise estimate failed; noise reduction stays off");
            None
        });
    with_default_noise_reduction(recipe, profile.as_ref())
}

/// Saves the edits of the merged photo at `path`, or says why it has none.
fn save_edits(path: &Path, recipe: &EditRecipe) -> Option<String> {
    rohditor_sidecar::save_recipe(&PhotoId::original(path), recipe)
        .err()
        .map(|error| error.to_string())
}
