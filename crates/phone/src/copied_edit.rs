//! Copying the look of one photo's edit to others.

use rohditor_core::LutSet;
use rohditor_edit::{EditRecipe, RecipeSection, WhiteBalance, copy_sections};
use rohditor_sidecar::{PhotoId, SidecarError, load_recipe, save_recipe_over};
use rohditor_smartpreview::{SmartPreviewError, read_smart_preview_metadata, smart_preview_path};

use crate::api::EditLock;
use crate::library::{StoredEdit, stored_edit};
use crate::lut;

/// What is copied: how the photo looks.
///
/// Not what belongs to one photo, nor what its smart preview was developed with, nor plugins: the phone
/// can apply neither of the last two.
const LOOK: [RecipeSection; 10] = [
    RecipeSection::Tone,
    RecipeSection::ToneCurve,
    RecipeSection::Presence,
    RecipeSection::WhiteBalance,
    RecipeSection::Saturation,
    RecipeSection::ColorMixer,
    RecipeSection::BlackAndWhite,
    RecipeSection::ColorGrading,
    RecipeSection::Lut,
    RecipeSection::Effects,
];

/// Whether `recipe` has a look of its own. `defaults` is that of an unedited photo, whose white balance
/// may be spelled out where the recipe has it by name.
pub(crate) fn has_look(recipe: &EditRecipe, defaults: &EditRecipe) -> bool {
    LOOK.into_iter().any(|section| {
        let is_as_shot = section == RecipeSection::WhiteBalance
            && recipe.color.white_balance == WhiteBalance::AsShot;
        !is_as_shot && section.is_changed(recipe, defaults)
    })
}

/// The look of an edit, to paste it to other photos.
#[cfg_attr(feature = "uniffi", derive(uniffi::Object))]
pub struct CopiedEdit {
    source: EditRecipe,
}

impl CopiedEdit {
    /// The look of `recipe`. `defaults` is what an unedited photo has.
    pub(crate) fn of(recipe: &EditRecipe, defaults: &EditRecipe) -> Self {
        let mut source = recipe.clone();
        // The desktop spells out the camera's white balance, which is only right for this photo. By name,
        // each photo gets its own.
        if !RecipeSection::WhiteBalance.is_changed(recipe, defaults) {
            source.color.white_balance = WhiteBalance::AsShot;
        }
        Self { source }
    }

    /// `luts` with that of this look, if the photo `id` has it in its folder.
    pub(crate) fn add_lut(&self, luts: LutSet, id: &PhotoId) -> LutSet {
        lut::add(luts, id, &self.source)
    }

    /// The LUT of this look, if it is not in `luts`. [`Self::paste_onto`] leaves it out.
    ///
    /// The phone does not copy the file from the folder of the other photo, because a sync only downloads
    /// LUTs, and deletes those that the cloud does not have.
    pub(crate) fn left_out_lut(&self, luts: &LutSet) -> Option<String> {
        lut::missing(luts, &self.source).map(str::to_owned)
    }

    /// `base` with this look. It keeps its own LUT setting if that of the look is not in `luts`.
    pub(crate) fn paste_onto(&self, base: &EditRecipe, luts: &LutSet) -> EditRecipe {
        let mut pasted = copy_sections(base, &self.source, &LOOK);
        if self.left_out_lut(luts).is_some() {
            pasted.lut.clone_from(&base.lut);
        }
        pasted
    }
}

/// Why an edit cannot be pasted to a photo.
#[derive(Debug, thiserror::Error)]
pub(crate) enum PasteError {
    #[error("The photo has no file name.")]
    NoFileName,
    #[error("This photo was edited in a newer Rohditor. Update the app to change it.")]
    NewerVersion,
    #[error("The edits of this photo cannot be read, so it cannot be changed here.")]
    Unreadable,
    #[error(transparent)]
    SmartPreview(#[from] SmartPreviewError),
    #[error(transparent)]
    Sidecar(#[from] SidecarError),
}

/// A paste to a photo that is not open, to undo it.
#[cfg_attr(feature = "uniffi", derive(uniffi::Object))]
pub struct PastedEdit {
    id: PhotoId,
    before: EditRecipe,
    after: EditRecipe,
    left_out_lut: Option<String>,
}

impl PastedEdit {
    /// Paste `edit` to the photo `id` and save it. An edit that a sync brings meanwhile stays as a
    /// snapshot.
    pub(crate) fn paste(id: PhotoId, edit: &CopiedEdit) -> Result<Self, PasteError> {
        let path = smart_preview_path(id.path()).ok_or(PasteError::NoFileName)?;
        // A photo without an edit starts with the noise reduction that is in there.
        let metadata = read_smart_preview_metadata(&path)?;
        let StoredEdit { recipe, lock } = stored_edit(&id, &metadata);
        match lock {
            Some(EditLock::NewerVersion) => return Err(PasteError::NewerVersion),
            Some(EditLock::Unreadable) => return Err(PasteError::Unreadable),
            None => {}
        }
        let luts = edit.add_lut(LutSet::default(), &id);
        let after = edit.paste_onto(&recipe, &luts);
        if after != recipe {
            save_recipe_over(&id, &after, Some(&recipe))?;
        }
        Ok(Self {
            id,
            before: recipe,
            after,
            left_out_lut: edit.left_out_lut(&luts),
        })
    }

    pub(crate) fn left_out_lut_name(&self) -> Option<&str> {
        self.left_out_lut.as_deref()
    }

    /// Put back the edit of before. Returns `false` and changes nothing if the photo has got another edit
    /// since.
    pub(crate) fn revert(&self) -> Result<bool, SidecarError> {
        if self.before == self.after {
            return Ok(true);
        }
        if load_recipe(&self.id)?.as_ref() != Some(&self.after) {
            return Ok(false);
        }
        save_recipe_over(&self.id, &self.before, Some(&self.after))?;
        Ok(true)
    }
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::path::Path;

    use rohditor_core::{default_recipe, unedited_recipe};
    use rohditor_edit::{DemosaicMethod, LutLook, NormalizedCropRect};
    use rohditor_lut::{content_hash, shared_lut_path};
    use rohditor_sidecar::{load_snapshots, save_recipe, sidecar_path};

    use super::*;
    use crate::api::{Adjustment, SmartPreviewStatus};
    use crate::library;
    use crate::open_photo::OpenPhoto;
    use crate::test_support::{write_smart_preview, write_unedited_smart_preview};

    const BLACK: &str = "LUT_3D_SIZE 2\n0 0 0\n0 0 0\n0 0 0\n0 0 0\n0 0 0\n0 0 0\n0 0 0\n0 0 0\n";

    fn copy_of(recipe: &EditRecipe) -> CopiedEdit {
        CopiedEdit::of(recipe, &default_recipe(None))
    }

    fn photo(folder: &Path, name: &str) -> PhotoId {
        let id = PhotoId::original(folder.join(name));
        write_smart_preview(&id);
        id
    }

    fn saved(id: &PhotoId) -> EditRecipe {
        load_recipe(id).expect("load").expect("an edit")
    }

    /// An edit with something in the look and something that belongs to its photo.
    fn edit() -> EditRecipe {
        let mut recipe = default_recipe(None);
        recipe.light.exposure_ev = 1.0;
        recipe.presence.clarity = 0.2;
        recipe.color.white_balance = WhiteBalance::TemperatureTint {
            temperature: 4000.0,
            tint: 0.1,
        };
        recipe.color.black_and_white.enabled = true;
        recipe.effects.grain.amount = 0.3;
        recipe.geometry.straighten_degrees = 2.0;
        recipe.noise_reduction.luminance = 0.4;
        recipe.demosaic = Some(DemosaicMethod::Amaze);
        recipe
    }

    fn lut_look() -> LutLook {
        LutLook {
            name: "Night".to_owned(),
            content_hash: content_hash(BLACK.as_bytes()),
            amount: 1.0,
        }
    }

    #[test]
    fn the_look_is_pasted_and_what_belongs_to_the_photo_stays() {
        let folder = tempfile::tempdir().expect("scratch folder");
        let id = photo(folder.path(), "a.ARW");
        let mut before = default_recipe(None);
        before.light.contrast = 0.5;
        before.color.saturation = 0.5;
        before.noise_reduction.luminance = 0.1;
        before.geometry.crop = Some(NormalizedCropRect {
            left: 0.0,
            top: 0.0,
            right: 1.0,
            bottom: 0.5,
        });
        save_recipe(&id, &before).expect("save");

        let pasted = PastedEdit::paste(id.clone(), &copy_of(&edit())).expect("paste");
        let expected = EditRecipe {
            geometry: before.geometry.clone(),
            noise_reduction: before.noise_reduction,
            demosaic: before.demosaic.clone(),
            ..edit()
        };
        assert_eq!(saved(&id), expected);
        assert!(pasted.revert().expect("undo"));
        assert_eq!(saved(&id), before);
        let snapshots = load_snapshots(&id).expect("load").snapshots;
        assert!(snapshots.is_empty(), "our own edits need none");
    }

    #[test]
    fn a_photo_without_an_edit_keeps_its_automatic_noise_reduction() {
        let folder = tempfile::tempdir().expect("scratch folder");
        let id = PhotoId::original(folder.path().join("a.ARW"));
        write_unedited_smart_preview(&id, Some(0.25));
        let pasted = PastedEdit::paste(id.clone(), &copy_of(&edit())).expect("paste");
        assert_eq!(saved(&id).noise_reduction.chroma, 0.25);
        assert_eq!(saved(&id).light, edit().light);
        assert_eq!(
            library::read(&id).smart_preview,
            SmartPreviewStatus::Current
        );
        assert!(pasted.revert().expect("undo"));
        assert_eq!(saved(&id), unedited_recipe(Some(0.25)));
    }

    #[test]
    fn an_undo_leaves_a_photo_alone_that_was_edited_since() {
        let folder = tempfile::tempdir().expect("scratch folder");
        let id = photo(folder.path(), "a.ARW");
        let pasted = PastedEdit::paste(id.clone(), &copy_of(&edit())).expect("paste");
        let mut newer = edit();
        newer.light.exposure_ev = 2.0;
        save_recipe(&id, &newer).expect("save");
        assert!(!pasted.revert().expect("nothing to undo"));
        assert_eq!(saved(&id), newer);
    }

    #[test]
    fn a_locked_edit_and_a_photo_without_a_smart_preview_stay_as_they_are() {
        let folder = tempfile::tempdir().expect("scratch folder");
        let id = photo(folder.path(), "a.ARW");
        let path = sidecar_path(&id).expect("path");
        fs::write(&path, "not json").expect("write");
        let copied = copy_of(&edit());
        let paste = |id: &PhotoId| PastedEdit::paste(id.clone(), &copied).err();
        assert!(matches!(paste(&id), Some(PasteError::Unreadable)));
        assert_eq!(fs::read_to_string(&path).expect("read"), "not json");

        save_recipe(&id, &edit()).expect("save");
        let newer = fs::read_to_string(&path).expect("read").replacen(
            "\"format_version\": 1",
            "\"format_version\": 9999",
            1,
        );
        fs::write(&path, &newer).expect("write");
        assert!(matches!(paste(&id), Some(PasteError::NewerVersion)));
        assert_eq!(fs::read_to_string(&path).expect("read"), newer);

        let gone = PhotoId::original(folder.path().join("gone.ARW"));
        assert!(matches!(paste(&gone), Some(PasteError::SmartPreview(_))));
        assert!(!sidecar_path(&gone).expect("path").exists());
    }

    #[test]
    fn a_lut_is_only_pasted_where_its_file_is() {
        let folder = tempfile::tempdir().expect("scratch folder");
        let id = photo(folder.path(), "a.ARW");
        let own = LutLook {
            name: "Own".to_owned(),
            content_hash: content_hash(b"own"),
            amount: 0.5,
        };
        let before = EditRecipe {
            lut: Some(own.clone()),
            ..default_recipe(None)
        };
        save_recipe(&id, &before).expect("save");
        let copied = copy_of(&EditRecipe {
            lut: Some(lut_look()),
            ..edit()
        });

        let without = PastedEdit::paste(id.clone(), &copied).expect("paste");
        assert_eq!(without.left_out_lut_name(), Some("Night"));
        assert_eq!(saved(&id).lut, Some(own));
        assert_eq!(saved(&id).light, edit().light);

        fs::write(
            shared_lut_path(folder.path(), &lut_look().content_hash),
            BLACK,
        )
        .expect("write");
        let with = PastedEdit::paste(id.clone(), &copied).expect("paste");
        assert_eq!(with.left_out_lut_name(), None);
        assert_eq!(saved(&id).lut, Some(lut_look()));

        // A look without a LUT takes away the one that the photo has.
        PastedEdit::paste(id.clone(), &copy_of(&edit())).expect("paste");
        assert_eq!(saved(&id).lut, None);
    }

    #[test]
    fn a_paste_to_the_open_photo_is_one_undo_step_with_its_lut() {
        let folder = tempfile::tempdir().expect("scratch folder");
        let other = tempfile::tempdir().expect("another folder");
        let id = photo(folder.path(), "a.ARW");
        let open = OpenPhoto::load(&id).expect("open");
        assert!(!open.has_own_look());
        let copied = copy_of(&EditRecipe {
            lut: Some(lut_look()),
            ..edit()
        });
        fs::write(
            shared_lut_path(folder.path(), &lut_look().content_hash),
            BLACK,
        )
        .expect("write");

        let before = open.render_rgba(100).expect("render").rgba;
        assert_eq!(open.paste_edit(&copied), None);
        assert!(open.has_own_look());
        assert_eq!(open.missing_lut_name(), None);
        let black = open.render_rgba(100).expect("render").rgba;
        assert!(
            black
                .as_chunks::<4>()
                .0
                .iter()
                .all(|p| *p == [0, 0, 0, 255])
        );
        open.write_sidecar().expect("save");
        assert_eq!(saved(&id).lut, Some(lut_look()));
        assert!(!open.differs_from_disk());
        open.change(|history, _| history.undo());
        assert!(!open.current_edit_state().can_undo);
        assert!(open.render_rgba(100).expect("render").rgba == before);

        // In a folder without the file.
        let open = OpenPhoto::load(&photo(other.path(), "b.ARW")).expect("open");
        assert_eq!(open.paste_edit(&copied).as_deref(), Some("Night"));
        assert_eq!(open.missing_lut_name(), None);
        assert!(open.has_own_look());
    }

    #[test]
    fn the_cameras_white_balance_is_not_copied_as_that_of_another_photo() {
        let folder = tempfile::tempdir().expect("scratch folder");
        let id = photo(folder.path(), "a.ARW");
        let temperature = |photo: &OpenPhoto| {
            let states = photo.current_edit_state().adjustments;
            let mut states = states.into_iter();
            let state = states.find(|state| state.adjustment == Adjustment::Temperature);
            state.expect("a slider").value
        };
        // As the desktop starts a photo, with only the exposure changed.
        let unedited = OpenPhoto::load(&id).expect("open");
        unedited.drag(Adjustment::Temperature, temperature(&unedited));
        unedited.drag(Adjustment::Exposure, 1.0);
        unedited.write_sidecar().expect("save");
        let spelled_out = saved(&id).color.white_balance;
        assert!(matches!(spelled_out, WhiteBalance::TemperatureTint { .. }));

        let open = OpenPhoto::load(&id).expect("open");
        let target = photo(folder.path(), "b.ARW");
        PastedEdit::paste(target.clone(), &open.copied_edit()).expect("paste");
        assert_eq!(saved(&target).light.exposure_ev, 1.0);
        assert_eq!(saved(&target).color.white_balance, WhiteBalance::AsShot);

        // One that the user chose is copied.
        open.drag(Adjustment::Temperature, 3000.0);
        PastedEdit::paste(target.clone(), &open.copied_edit()).expect("paste");
        let target = OpenPhoto::load(&target).expect("open");
        assert_eq!(temperature(&target), 3000.0);
    }

    #[test]
    fn what_belongs_to_the_photo_is_no_look_and_unsaved_changes_are_copied() {
        let folder = tempfile::tempdir().expect("scratch folder");
        let id = photo(folder.path(), "a.ARW");
        let mut cropped = unedited_recipe(None);
        cropped.geometry.straighten_degrees = 2.0;
        cropped.noise_reduction.luminance = 0.4;
        save_recipe(&id, &cropped).expect("save");
        let open = OpenPhoto::load(&id).expect("open");
        assert!(!open.has_own_look());

        open.drag(Adjustment::Exposure, 1.5);
        assert!(open.has_own_look());
        let target = photo(folder.path(), "b.ARW");
        PastedEdit::paste(target.clone(), &open.copied_edit()).expect("paste");
        assert_eq!(saved(&target).light.exposure_ev, 1.5);
        assert_eq!(saved(&target).geometry, EditRecipe::default().geometry);
    }
}
