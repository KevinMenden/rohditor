//! Choosing between the versions of an edit that two devices changed: the one in the sidecar and
//! its **Conflict copies**.

use super::OpenDocument;
use crate::mask_inference::MaskService;
use crate::tools::ActiveTool;

impl OpenDocument {
    /// How many other versions of the edit are beside the sidecar. None before the photo is open,
    /// because the user can only choose between versions they see.
    pub fn conflict_copies(&self) -> usize {
        if self.frame.is_some() {
            self.disk.conflict_copies()
        } else {
            0
        }
    }

    /// Let the shown version and the other one trade places, so that doing it again leads back.
    /// Several others take turns. The shown version becomes a conflict copy of `device`.
    ///
    /// The undo history goes, as when the photo is opened: an undo across the versions would save
    /// this one over the other. No save of this photo may be under way.
    ///
    /// The other version may be a photo without edits. It then gets its default recipe as when it
    /// is opened, with `automatic_noise_reduction` if the caller goes on with
    /// [`Self::start_default_noise_estimate`].
    ///
    /// A running AI mask or plugin command is cancelled, unless the versions stay as they are.
    ///
    /// # Errors
    ///
    /// Says why the versions did not trade places.
    pub fn use_other_version(
        &mut self,
        tool: &mut ActiveTool,
        masks: &MaskService,
        device: &str,
        automatic_noise_reduction: bool,
    ) -> Result<(), String> {
        self.save_shown_version(tool)?;
        let used = self.disk.use_conflict_copy(&self.photo_id(), device);
        let Some(edit) = used.map_err(|error| error.to_string())? else {
            return Err("The other version is gone.".to_owned());
        };
        // Their answers are meant for the version shown so far.
        self.cancel_ai_mask(masks);
        self.cancel_command();
        self.noise.drop_pending_suggestion();
        let recipe = match edit.recipe {
            Some(recipe) => {
                self.initialize_white_balance_from_metadata = false;
                self.noise.keep_saved_edit();
                recipe
            }
            None => {
                self.noise.follow_default(automatic_noise_reduction);
                self.default_recipe()
            }
        };
        self.edits.replace_clean_baseline(recipe);
        tool.sync(self.edits.recipe());
        self.load_snapshots();
        Ok(())
    }

    /// Delete the other versions, because the user keeps the shown one.
    ///
    /// # Errors
    ///
    /// Says why they are still there, for example because the files changed since the user saw
    /// them.
    pub fn keep_this_version(&mut self, tool: &mut ActiveTool) -> Result<(), String> {
        self.save_shown_version(tool)?;
        match self.disk.delete_conflict_copies(&self.photo_id()) {
            Ok(true) => Ok(()),
            Ok(false) => {
                Err("The versions have just changed. Compare them again, then choose.".to_owned())
            }
            Err(error) => Err(error.to_string()),
        }
    }

    /// Save unsaved edits now, also what `tool` drafted: they belong to the shown version.
    fn save_shown_version(&mut self, tool: &mut ActiveTool) -> Result<(), String> {
        if self.spots_being_placed().next().is_some() {
            return Err("A retouch spot is still being placed, try again.".to_owned());
        }
        // The caller renders again in any case.
        let _ = tool.apply(self);
        self.edits.finish_gesture();
        if !self.is_dirty() {
            return Ok(());
        }
        let recipe = self.edits.recipe().clone();
        let saved = (self.disk.save(&self.photo_id(), &recipe))
            .map_err(|error| format!("Could not save edits: {error}"))?;
        self.edits
            .mark_saved_if_current(self.edits.revision(), &recipe);
        if saved.kept_other {
            self.load_snapshots();
        }
        Ok(())
    }
}

#[cfg(test)]
// Tests unwrap freely; a failure panics with a useful backtrace anyway.
#[allow(clippy::unwrap_used)]
mod tests {
    use std::fs;
    use std::path::{Path, PathBuf};
    use std::sync::Arc;

    use rohditor_core::{PreviewOptions, default_recipe};
    use rohditor_edit::{AiMaskKind, EditRecipe};
    use rohditor_sidecar::marks::MarksChange;
    use rohditor_sidecar::{
        PhotoId, load_edit, load_recipe, load_snapshots, save_recipe, sidecar_path, update_marks,
    };

    use super::super::AiMaskTarget;
    use super::super::ai_masks::AiMaskState;
    use super::*;
    use crate::coordinator::RenderCoordinator;
    use crate::coordinator::test_support::{fake_frame, fixture_command};
    use crate::disk_edit::{DiskEdit, WatchedSidecar};
    use crate::mask_inference::MaskServiceLimits;
    use crate::mask_inference::testing::FakeProvider;

    fn masks() -> MaskService {
        let (provider, ..) = FakeProvider::new();
        MaskService::start(provider, MaskServiceLimits::default(), crate::wake::noop()).unwrap()
    }

    fn exposed(exposure_ev: f32) -> EditRecipe {
        let mut recipe = default_recipe(None);
        recipe.light.exposure_ev = exposure_ev;
        recipe
    }

    /// Turn the sidecar of `photo` into the conflict file of a sync app.
    fn set_aside(photo: &PhotoId, name: &str) -> PathBuf {
        let theirs = photo.path().with_file_name(name);
        fs::rename(sidecar_path(photo).unwrap(), &theirs).unwrap();
        theirs
    }

    /// The photo of `folder`, open and developed, and its watched sidecar.
    fn open(folder: &Path) -> (OpenDocument, WatchedSidecar) {
        let photo = PhotoId::original(folder.join("photo.ARW"));
        let saved = load_edit(&photo).unwrap();
        let disk = DiskEdit::new(&saved);
        let recipe = saved.recipe.unwrap_or_else(|| default_recipe(None));
        let mut document = OpenDocument::opening(1, photo.path().to_owned(), recipe, None)
            .with_disk_edit(disk.clone());
        document.frame = Some(Arc::new(fake_frame()));
        (document, WatchedSidecar::new(photo, disk))
    }

    #[test]
    fn the_versions_trade_places_and_one_is_kept() {
        let folder = tempfile::tempdir().unwrap();
        let photo = PhotoId::original(folder.path().join("photo.ARW"));
        save_recipe(&photo, &exposed(2.0)).unwrap();
        let theirs = set_aside(&photo, "photo.ARW-laptop-safeBackup-0001.rohdit");
        save_recipe(&photo, &exposed(1.0)).unwrap();
        let (mut document, mut sidecar) = open(folder.path());
        assert!(sidecar.check());
        assert_eq!(document.conflict_copies(), 1);
        assert!(!sidecar.check(), "no news");

        // Unsaved edits are part of the shown version.
        let tool = &mut ActiveTool::default();
        document.edits.set_discrete(exposed(1.5));
        document
            .use_other_version(tool, &masks(), "desktop", true)
            .unwrap();
        assert_eq!(document.edits.recipe(), &exposed(2.0));
        assert!(!document.is_dirty() && !document.edits.can_undo());
        assert_eq!(load_recipe(&photo).unwrap(), Some(exposed(2.0)));
        assert!(!theirs.exists());
        assert_eq!(document.conflict_copies(), 1);
        assert!(!sidecar.check(), "its own change is no news");

        document
            .use_other_version(tool, &masks(), "desktop", true)
            .unwrap();
        assert_eq!(document.edits.recipe(), &exposed(1.5));
        document.edits.set_discrete(exposed(1.6));
        document.keep_this_version(tool).unwrap();
        assert_eq!(document.conflict_copies(), 0);
        assert_eq!(load_recipe(&photo).unwrap(), Some(exposed(1.6)));
        assert_eq!(fs::read_dir(folder.path()).unwrap().count(), 1);
        assert!(load_snapshots(&photo).unwrap().snapshots.is_empty());
        assert!(
            document
                .use_other_version(tool, &masks(), "desktop", true)
                .is_err()
        );
    }

    #[test]
    fn nothing_is_deleted_that_the_user_has_not_seen() {
        let folder = tempfile::tempdir().unwrap();
        let photo = PhotoId::original(folder.path().join("photo.ARW"));
        save_recipe(&photo, &exposed(2.0)).unwrap();
        set_aside(&photo, "photo.ARW-laptop-1.rohdit");
        save_recipe(&photo, &exposed(1.0)).unwrap();
        let (mut document, mut sidecar) = open(folder.path());
        sidecar.check();
        let tool = &mut ActiveTool::default();

        // One more version came.
        save_recipe(&photo, &exposed(3.0)).unwrap();
        set_aside(&photo, "photo.ARW-laptop-2.rohdit");
        save_recipe(&photo, &exposed(1.0)).unwrap();
        assert!(document.keep_this_version(tool).is_err());
        assert_eq!(document.conflict_copies(), 2, "now the user knows");

        // The sidecar was replaced.
        save_recipe(&photo, &exposed(4.0)).unwrap();
        assert!(document.keep_this_version(tool).is_err());
        assert_eq!(fs::read_dir(folder.path()).unwrap().count(), 3);
        assert!(sidecar.check());
        assert!(document.load_disk_change(tool));
        document.keep_this_version(tool).unwrap();
        assert_eq!(load_recipe(&photo).unwrap(), Some(exposed(4.0)));
    }

    #[test]
    fn a_version_can_be_a_photo_without_edits() {
        let folder = tempfile::tempdir().unwrap();
        let photo = PhotoId::original(folder.path().join("photo.ARW"));
        update_marks(&photo, |marks| marks.with(MarksChange::Rating(3))).unwrap();
        set_aside(
            &photo,
            "photo.ARW (conflicted copy 2026-12-28 093612).rohdit",
        );
        save_recipe(&photo, &exposed(1.0)).unwrap();
        let (mut document, mut sidecar) = open(folder.path());
        sidecar.check();
        let tool = &mut ActiveTool::default();

        document
            .use_other_version(tool, &masks(), "desktop", true)
            .unwrap();
        assert_eq!(document.edits.recipe(), &document.default_recipe());
        assert!(!document.is_dirty());
        document.keep_this_version(tool).unwrap();
        assert_eq!(load_recipe(&photo).unwrap(), None);
    }

    #[test]
    fn a_damaged_version_stays_where_it_is() {
        let folder = tempfile::tempdir().unwrap();
        let photo = PhotoId::original(folder.path().join("photo.ARW"));
        save_recipe(&photo, &exposed(1.0)).unwrap();
        let theirs = folder.path().join("photo.ARW-laptop-1.rohdit");
        fs::write(&theirs, "half a file").unwrap();
        let (mut document, mut sidecar) = open(folder.path());
        sidecar.check();

        let tool = &mut ActiveTool::default();
        assert!(
            document
                .use_other_version(tool, &masks(), "desktop", true)
                .is_err()
        );
        assert_eq!(document.edits.recipe(), &exposed(1.0));
        assert!(theirs.exists());
    }

    #[test]
    fn running_work_stops_only_when_the_versions_did_swap() {
        let folder = tempfile::tempdir().unwrap();
        let photo = PhotoId::original(folder.path().join("photo.ARW"));
        save_recipe(&photo, &exposed(1.0)).unwrap();
        let theirs = folder.path().join("photo.ARW-laptop-1.rohdit");
        fs::write(&theirs, "half a file").unwrap();
        let (mut document, _) = open(folder.path());
        let coordinator = RenderCoordinator::new(crate::wake::noop()).unwrap();
        (document.run_command(
            &coordinator,
            fixture_command("spin"),
            PreviewOptions::default(),
        ))
        .unwrap();
        document.ai_mask = AiMaskState::Proxy {
            kind: AiMaskKind::Sky,
            target: AiMaskTarget::NewLayer,
            ticket: document.ticket(),
        };

        let tool = &mut ActiveTool::default();
        assert!(
            document
                .use_other_version(tool, &masks(), "desktop", true)
                .is_err()
        );
        assert!(document.running_command().is_some());
        assert!(document.ai_mask_status().is_some());

        fs::copy(sidecar_path(&photo).unwrap(), &theirs).unwrap();
        document
            .use_other_version(tool, &masks(), "desktop", true)
            .unwrap();
        assert!(document.running_command().is_none());
        assert!(document.ai_mask_status().is_none());
    }

    /// `rohditor-sidecar` has a list of its own, because it knows nothing of RAW files.
    #[test]
    fn the_conflict_files_of_every_raw_format_are_known() {
        for extension in rohditor_raw::SUPPORTED_EXTENSIONS
            .iter()
            .chain(rohditor_raw::UNSUPPORTED_RAW_EXTENSIONS)
        {
            let name = format!("a.{extension}-laptop-1.rohdit");
            let sidecar = rohditor_sidecar::parse_conflict_copy_name(&name);
            assert_eq!(sidecar, Some(format!("a.{extension}.rohdit")));
        }
    }
}
