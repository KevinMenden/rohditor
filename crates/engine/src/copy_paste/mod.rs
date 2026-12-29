//! Copy settings from one photo and paste them onto others.
//!
//! [`CopiedSettings`] holds the chosen [`RecipeSection`]s of one photo's
//! recipe. Pasting leaves every other section of the target alone:
//!
//! - onto the open photo with [`crate::open_document::OpenDocument::paste_settings`],
//!   which is one undo step;
//! - onto photos that are not open with [`paste_to_sidecars`], which writes
//!   their recipe sidecars with the same validation as a normal save.
//!
//! "Sync" is not a separate operation: copy the active photo's current
//! settings, then paste them onto the selection.

#[cfg(test)]
mod tests;

use std::path::{Path, PathBuf};

use rohditor_core::{StartingWhiteBalance, starting_recipe};
use rohditor_edit::{EditRecipe, RecipeSection};

use crate::presets::{ApplyOptions, Preset, PresetError};

/// The name the settings carry internally; it is never shown or stored.
const COPIED_NAME: &str = "Copied settings";

/// Some sections of one photo's recipe, ready to paste.
#[derive(Debug, Clone, PartialEq)]
pub struct CopiedSettings {
    source: PathBuf,
    preset: Preset,
}

impl CopiedSettings {
    /// Copy `sections` of `recipe`, the recipe of the photo at `source`. Fails
    /// for an invalid recipe or no sections.
    pub fn new(
        source: &Path,
        recipe: &EditRecipe,
        sections: &[RecipeSection],
    ) -> Result<Self, PresetError> {
        Ok(Self {
            source: source.to_path_buf(),
            preset: Preset::new(COPIED_NAME, recipe, sections)?,
        })
    }

    /// The sections a copy starts with: those that describe a taste. The ones
    /// that describe one photo (white balance, lens, crop, masks, ...) are left
    /// for the person to opt into.
    #[must_use]
    pub fn default_sections() -> Vec<RecipeSection> {
        RecipeSection::ALL
            .into_iter()
            .filter(|section| !section.is_photo_specific())
            .collect()
    }

    /// The photo the settings come from.
    pub fn source(&self) -> &Path {
        &self.source
    }

    /// The sections that were copied, in the Edit panel's order.
    pub fn sections(&self) -> Vec<RecipeSection> {
        self.preset.sections()
    }

    /// `base` with the copied settings, restricted as `options` says. Pure: the
    /// caller owns undo and revisions.
    #[must_use]
    pub fn apply(&self, base: &EditRecipe, options: &ApplyOptions) -> EditRecipe {
        self.preset.apply(base, options)
    }
}

/// What happened to one photo of a paste.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PasteOutcome {
    /// The photo's sidecar now holds the pasted settings.
    Pasted,
    /// The photo already had these settings; nothing was written.
    Unchanged,
    /// The photo's sidecar was left as it was, with the reason.
    Failed(String),
}

/// One photo (or **Virtual copy**) of a paste and what happened to it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PhotoPaste {
    pub photo: rohditor_sidecar::PhotoId,
    pub outcome: PasteOutcome,
}

/// Paste `sections` (`None` for all) of `copied` onto the sidecars of `photos`,
/// one result per photo in the order given. A photo that fails does not stop
/// the others, and its sidecar is not touched.
///
/// Meant for photos that are not open: an open photo is pasted onto with
/// [`crate::open_document::OpenDocument::paste_settings`] so that the paste can
/// be undone and does not race with its autosave. Settings that depend on the
/// photo (a lens profile it lacks) cannot be checked here; they are written
/// and left to the renderer, which reports them when the photo is opened.
pub fn paste_to_sidecars(
    copied: &CopiedSettings,
    photos: &[rohditor_sidecar::PhotoId],
    sections: Option<&[RecipeSection]>,
) -> Vec<PhotoPaste> {
    photos
        .iter()
        .map(|photo| PhotoPaste {
            photo: photo.clone(),
            outcome: paste_to_sidecar(copied, photo, sections),
        })
        .collect()
}

fn paste_to_sidecar(
    copied: &CopiedSettings,
    photo: &rohditor_sidecar::PhotoId,
    sections: Option<&[RecipeSection]>,
) -> PasteOutcome {
    let base = match closed_photo_recipe(photo) {
        Ok(base) => base,
        Err(reason) => return PasteOutcome::Failed(reason),
    };
    let options = ApplyOptions {
        sections: sections.map(<[_]>::to_vec),
        ..ApplyOptions::default()
    };
    let next = copied.apply(&base, &options);
    if next == base {
        return PasteOutcome::Unchanged;
    }
    match rohditor_sidecar::save_recipe(photo, &next) {
        Ok(_) => PasteOutcome::Pasted,
        Err(error) => PasteOutcome::Failed(error.to_string()),
    }
}

/// The edits of a photo that is not open: those in its sidecar, or the ones it starts from. The
/// error is for the user. A sidecar that cannot be read must not be replaced: that would lose the
/// edits in it.
pub(crate) fn closed_photo_recipe(photo: &rohditor_sidecar::PhotoId) -> Result<EditRecipe, String> {
    if !photo.path().is_file() {
        return Err("the photo does not exist".to_owned());
    }
    if photo.is_copy() && !photo.sidecar_path().is_some_and(|p| p.is_file()) {
        return Err("the virtual copy does not exist".to_owned());
    }
    let saved = rohditor_sidecar::load_recipe(photo).map_err(|error| error.to_string())?;
    Ok(saved.unwrap_or_else(unsaved_photo_recipe))
}

/// The recipe of a photo that has no sidecar, without reading the photo.
///
/// Opening such a photo derives its defaults from the file (the as-shot white
/// balance, the estimated noise reduction), but a sidecar that exists is taken
/// as it is. So the white balance is stored as the camera's, which is resolved
/// when the photo is rendered; the noise reduction stays off until chosen.
pub(crate) fn unsaved_photo_recipe() -> EditRecipe {
    starting_recipe(StartingWhiteBalance::AsShot, None)
}
