//! Taking over an edit that somebody else saved in the open photo's sidecar.

use rohditor_core::default_recipe;

use super::OpenDocument;
use crate::autosave::Autosave;
use crate::tools::ActiveTool;

impl OpenDocument {
    /// Load the edit that the [`SidecarWatcher`](crate::sidecar_watcher::SidecarWatcher) found on
    /// disk, as one undo step. Returns whether the recipe changed.
    ///
    /// Unsaved work, also what `tool` drafted, is never replaced: then nothing happens, and
    /// saving that work keeps the edit on disk as a snapshot (see [`DiskEdit`]). If the work is
    /// undone instead, the next call loads the edit. Only a newer version's edit makes the photo
    /// read-only at once, as nothing can be saved over it. Call it whenever the frontend is woken.
    ///
    /// [`DiskEdit`]: crate::disk_edit::DiskEdit
    #[must_use = "the caller must queue a preview"]
    pub fn load_disk_change(&mut self, tool: &mut ActiveTool) -> bool {
        if self.has_unsaved_work(tool) {
            self.follow_read_only();
            return false;
        }
        let Some(edit) = self.disk.take_found() else {
            return false;
        };
        self.mark_writable();
        if edit.read_only {
            self.mark_read_only();
        }
        let Some(recipe) = edit.recipe else {
            return false;
        };
        // The photo has a saved edit now, so it no longer follows the file's defaults.
        self.initialize_white_balance_from_metadata = false;
        self.noise.keep_saved_edit();
        let changed = self.edits.load_saved(recipe);
        tool.sync(self.edits.recipe());
        self.load_snapshots();
        changed
    }

    /// Whether there is work, also what `tool` drafted, that the next save would write over an
    /// edit that somebody else puts on disk now.
    pub fn has_unsaved_work(&self, tool: &ActiveTool) -> bool {
        self.is_dirty()
            || self.edits.gesture_active()
            || tool.is_modified()
            || self.spots_being_placed().next().is_some()
    }

    /// The document was opened with an edit that could not be saved. It counts as unsaved work, so
    /// that an edit found on disk does not replace it.
    pub fn mark_unsaved(&mut self) {
        let on_disk = self.disk.known().unwrap_or_else(|| default_recipe(None));
        self.edits.mark_unsaved(on_disk);
        self.follow_read_only();
    }

    /// Stop or resume saving the unsaved work, depending on who wrote the edit on disk.
    fn follow_read_only(&mut self) {
        match self.disk.read_only() {
            Some(true) if !self.read_only => self.mark_read_only(),
            Some(false) if self.read_only => {
                self.mark_writable();
                // The save that came due meanwhile was skipped.
                self.autosave = Autosave::default();
            }
            _ => {}
        }
    }

    /// Take back what [`Self::mark_read_only`] did, and any other warning about the edit that was
    /// on disk before.
    fn mark_writable(&mut self) {
        self.edit_warning = None;
        self.read_only = false;
    }
}

#[cfg(test)]
// Tests unwrap freely; a failure panics with a useful backtrace anyway.
#[allow(clippy::unwrap_used)]
mod tests {
    use std::fs;
    use std::path::Path;
    use std::time::Instant;

    use rohditor_edit::EditRecipe;
    use rohditor_sidecar::marks::MarksChange;
    use rohditor_sidecar::{
        CHANGED_EDIT_NAME, SavedEdit, load_edit, load_recipe, save_recipe, sidecar_path,
        update_marks,
    };

    use super::*;
    use crate::coordinator::test_support::fake_frame;
    use crate::disk_edit::{DiskEdit, WatchedSidecar};

    fn exposed(exposure_ev: f32) -> EditRecipe {
        let mut recipe = default_recipe(None);
        recipe.light.exposure_ev = exposure_ev;
        recipe
    }

    /// The photo of `folder` as a frontend opens it, and its watched sidecar.
    fn open(folder: &Path) -> (OpenDocument, WatchedSidecar) {
        let path = folder.join("photo.ARW");
        let photo = rohditor_sidecar::PhotoId::original(&path);
        let (saved, warning) = match load_edit(&photo) {
            Ok(saved) => (saved, None),
            Err(error) => (SavedEdit::default(), Some(error.to_string())),
        };
        let new_photo = saved.recipe.is_none();
        let disk = DiskEdit::new(&saved);
        let recipe = saved.recipe.unwrap_or_else(|| default_recipe(None));
        let mut document =
            OpenDocument::opening(1, path, recipe, warning).with_disk_edit(disk.clone());
        if new_photo {
            document.mark_new_photo(true);
        }
        (document, WatchedSidecar::new(photo, disk))
    }

    /// Save the document's edit as the save worker does. Returns whether another was kept.
    fn save(document: &mut OpenDocument) -> bool {
        let recipe = document.edits.recipe().clone();
        let saved = document.disk.save(&document.photo_id(), &recipe).unwrap();
        let revision = document.edits.revision();
        assert!(document.edits.mark_saved_if_current(revision, &recipe));
        saved.kept_other
    }

    #[test]
    fn a_changed_edit_is_loaded_as_one_undo_step() {
        let folder = tempfile::tempdir().unwrap();
        let (mut document, mut sidecar) = open(folder.path());
        let mut tool = ActiveTool::default();
        document.edits.set_discrete(exposed(0.1));
        save(&mut document);
        assert!(!sidecar.check(), "its own save");

        save_recipe(&document.photo_id(), &exposed(0.75)).unwrap();
        assert!(sidecar.check());
        assert!(document.load_disk_change(&mut tool));
        assert_eq!(document.edits.recipe(), &exposed(0.75));
        assert!(!document.is_dirty());
        assert!(!sidecar.check());
        assert!(!document.load_disk_change(&mut tool), "only once");

        assert!(document.edits.undo());
        assert_eq!(document.edits.recipe(), &exposed(0.1));
        assert!(!save(&mut document), "the loaded edit is a known one");
    }

    #[test]
    fn work_in_progress_is_unsaved_until_it_is_saved() {
        let folder = tempfile::tempdir().unwrap();
        let (mut document, _) = open(folder.path());
        let tool = ActiveTool::default();
        assert!(!document.has_unsaved_work(&tool));
        document.edits.begin_gesture();
        assert!(document.has_unsaved_work(&tool), "nothing moved yet");
        document.edits.finish_gesture();
        assert!(!document.has_unsaved_work(&tool));
        document.edits.set_discrete(exposed(0.1));
        assert!(document.has_unsaved_work(&tool));
        save(&mut document);
        assert!(!document.has_unsaved_work(&tool));
    }

    #[test]
    fn unsaved_edits_stay_and_saving_them_keeps_the_other_edit() {
        let folder = tempfile::tempdir().unwrap();
        let (mut document, mut sidecar) = open(folder.path());
        let mut tool = ActiveTool::default();
        document.edits.set_discrete(exposed(0.1));
        save(&mut document);

        document.edits.set_discrete(exposed(0.2));
        save_recipe(&document.photo_id(), &exposed(0.75)).unwrap();
        assert!(sidecar.check());
        assert!(!document.load_disk_change(&mut tool));
        assert_eq!(document.edits.recipe(), &exposed(0.2));

        assert!(save(&mut document));
        let photo = document.photo_id();
        assert_eq!(load_recipe(&photo).unwrap(), Some(exposed(0.2)));
        document.load_snapshots();
        let kept = &document.snapshots()[0];
        assert_eq!(kept.name, CHANGED_EDIT_NAME);
        assert_eq!(kept.recipe, exposed(0.75));
        assert!(!sidecar.check());
        assert!(!document.load_disk_change(&mut tool), "it was dealt with");
    }

    #[test]
    fn undoing_the_unsaved_edits_loads_the_change_after_all() {
        let folder = tempfile::tempdir().unwrap();
        let (mut document, mut sidecar) = open(folder.path());
        let mut tool = ActiveTool::default();
        document.edits.set_discrete(exposed(0.2));
        save_recipe(&document.photo_id(), &exposed(0.75)).unwrap();
        assert!(sidecar.check());
        assert!(!document.load_disk_change(&mut tool));
        assert!(document.edits.undo());
        assert!(document.load_disk_change(&mut tool));
        assert_eq!(document.edits.recipe(), &exposed(0.75));
    }

    #[test]
    fn an_edit_that_could_not_be_saved_is_not_replaced_when_the_photo_is_opened_again() {
        let folder = tempfile::tempdir().unwrap();
        let (mut document, _) = open(folder.path());
        document.edits.set_discrete(exposed(0.1));
        save(&mut document);
        let reopen = || {
            let mut reopened = OpenDocument::opening(2, document.path.clone(), exposed(0.2), None)
                .with_disk_edit(document.disk.clone());
            reopened.mark_unsaved();
            reopened
        };
        let mut reopened = reopen();
        assert!(reopened.is_dirty());

        let photo = document.photo_id();
        let mut sidecar = WatchedSidecar::new(photo.clone(), document.disk.clone());
        let path = save_recipe(&photo, &exposed(0.75)).unwrap();
        assert!(sidecar.check());
        assert!(!reopened.load_disk_change(&mut ActiveTool::default()));
        assert_eq!(reopened.edits.recipe(), &exposed(0.2));
        assert!(save(&mut reopened), "the other edit is a snapshot");

        // A newer version's edit that the closed document already took.
        let newer = fs::read_to_string(&path).unwrap().replacen(
            "\"format_version\": ",
            "\"format_version\": 9",
            1,
        );
        fs::write(&path, newer).unwrap();
        assert!(sidecar.check());
        assert!(document.disk.take_found().is_some());
        assert!(reopen().read_only);
    }

    #[test]
    fn a_rating_is_no_changed_edit() {
        let folder = tempfile::tempdir().unwrap();
        let (mut document, mut sidecar) = open(folder.path());
        document.edits.set_discrete(exposed(0.1));
        save(&mut document);
        assert!(!sidecar.check());
        update_marks(&document.photo_id(), |marks| {
            marks.with(MarksChange::Rating(4))
        })
        .unwrap();
        assert!(!sidecar.check());
    }

    #[test]
    fn the_edit_stays_when_its_sidecar_is_deleted_and_is_saved_again() {
        let folder = tempfile::tempdir().unwrap();
        let (mut document, mut sidecar) = open(folder.path());
        let mut tool = ActiveTool::default();
        document.edits.set_discrete(exposed(0.1));
        save(&mut document);
        assert!(!sidecar.check());

        let photo = document.photo_id();
        fs::remove_file(sidecar_path(&photo).unwrap()).unwrap();
        assert!(!sidecar.check());
        assert!(!document.load_disk_change(&mut tool));
        assert_eq!(document.edits.recipe(), &exposed(0.1));

        document.edits.set_discrete(exposed(0.2));
        assert!(!save(&mut document));
        assert_eq!(load_recipe(&photo).unwrap(), Some(exposed(0.2)));
    }

    #[test]
    fn a_half_written_sidecar_is_read_once_it_is_complete() {
        let folder = tempfile::tempdir().unwrap();
        let photo = rohditor_sidecar::PhotoId::original(folder.path().join("photo.ARW"));
        fs::write(sidecar_path(&photo).unwrap(), "{\"format_version\":").unwrap();
        let (mut document, mut sidecar) = open(folder.path());
        assert!(
            document.edit_warning().is_some(),
            "the edit could not be loaded"
        );
        assert!(!sidecar.check());
        save_recipe(&photo, &exposed(0.75)).unwrap();
        assert!(sidecar.check());
        assert!(document.load_disk_change(&mut ActiveTool::default()));
        assert_eq!(document.edit_warning(), None);
    }

    #[test]
    fn a_newer_version_that_changed_only_what_is_unknown_here_makes_the_photo_read_only() {
        let folder = tempfile::tempdir().unwrap();
        let (mut document, mut sidecar) = open(folder.path());
        let mut tool = ActiveTool::default();
        document.edits.set_discrete(exposed(0.5));
        save(&mut document);
        assert!(!sidecar.check());
        let path = sidecar_path(&document.photo_id()).unwrap();
        let ours = fs::read_to_string(&path).unwrap();
        let newer = ours.replacen(
            "\"format_version\": ",
            "\"glow\": 1, \"format_version\": 9",
            1,
        );
        fs::write(&path, newer).unwrap();
        assert!(sidecar.check());
        assert!(!document.load_disk_change(&mut tool), "the same recipe");
        assert!(document.read_only && document.edit_warning().is_some());

        // And back, with the recipe still the same.
        fs::write(&path, ours).unwrap();
        assert!(sidecar.check());
        assert!(!document.load_disk_change(&mut tool));
        assert!(!document.read_only && document.edit_warning().is_none());
    }

    #[test]
    fn a_newer_edit_that_makes_no_sense_here_leaves_the_open_one_read_only() {
        let folder = tempfile::tempdir().unwrap();
        let (mut document, mut sidecar) = open(folder.path());
        let mut tool = ActiveTool::default();
        document.edits.set_discrete(exposed(0.5));
        save(&mut document);
        assert!(!sidecar.check());
        let path = sidecar_path(&document.photo_id()).unwrap();
        let ours = fs::read_to_string(&path).unwrap();
        let newer = ours
            .replacen("\"schema_version\": ", "\"schema_version\": 9", 1)
            .replacen("\"exposure_ev\": 0.5", "\"exposure_ev\": \"auto\"", 1);
        fs::write(&path, newer).unwrap();
        assert!(sidecar.check());
        assert!(!document.load_disk_change(&mut tool));
        assert!(document.read_only && document.edit_warning().is_some());
        assert_eq!(document.edits.recipe(), &exposed(0.5));

        fs::write(&path, ours).unwrap();
        assert!(sidecar.check());
        assert!(!document.load_disk_change(&mut tool));
        assert!(!document.read_only && document.edit_warning().is_none());
    }

    #[test]
    fn the_first_edit_of_a_photo_being_opened_is_not_replaced_by_its_defaults() {
        let folder = tempfile::tempdir().unwrap();
        let (mut document, mut sidecar) = open(folder.path());
        save_recipe(&document.photo_id(), &exposed(0.75)).unwrap();
        assert!(sidecar.check());
        assert!(document.load_disk_change(&mut ActiveTool::default()));
        document.metadata_ready(fake_frame().info);
        assert_eq!(document.edits.recipe(), &exposed(0.75));
    }

    #[test]
    fn a_newer_versions_edit_makes_the_photo_read_only_until_it_is_replaced() {
        let folder = tempfile::tempdir().unwrap();
        let (mut document, mut sidecar) = open(folder.path());
        let mut tool = ActiveTool::default();
        let photo = document.photo_id();
        let path = save_recipe(&photo, &exposed(0.5)).unwrap();
        let newer = fs::read_to_string(&path).unwrap().replacen(
            "\"format_version\": ",
            "\"format_version\": 9",
            1,
        );
        fs::write(&path, newer).unwrap();
        assert!(sidecar.check());
        assert!(document.load_disk_change(&mut tool));
        assert!(document.read_only && document.edit_warning().is_some());

        fs::remove_file(&path).unwrap();
        save_recipe(&photo, &exposed(0.75)).unwrap();
        assert!(sidecar.check());
        assert!(document.load_disk_change(&mut tool));
        assert!(!document.read_only && document.edit_warning().is_none());
    }

    #[test]
    fn a_newer_versions_edit_makes_the_photo_read_only_despite_unsaved_edits() {
        let folder = tempfile::tempdir().unwrap();
        let (mut document, mut sidecar) = open(folder.path());
        let mut tool = ActiveTool::default();
        document.edits.set_discrete(exposed(0.1));
        save(&mut document);
        assert!(!sidecar.check());
        let photo = document.photo_id();
        let path = sidecar_path(&photo).unwrap();
        let ours = fs::read_to_string(&path).unwrap();
        let newer = ours.replacen("\"format_version\": ", "\"format_version\": 9", 1);

        document.edits.set_discrete(exposed(0.2));
        fs::write(&path, newer).unwrap();
        assert!(sidecar.check());
        assert!(!document.load_disk_change(&mut tool));
        let unsaved = document.edits.recipe().clone();
        assert!(document.disk.save(&photo, &unsaved).is_err());
        assert!(document.read_only && document.edit_warning().is_some());
        assert_eq!(unsaved, exposed(0.2));
        let (now, revision) = (Instant::now(), document.edits.revision());
        document.autosave.observe(revision, false, now);

        // Once this version's edit is back, the unsaved ones are saved after all.
        fs::write(&path, ours).unwrap();
        assert!(sidecar.check(), "the document has to be told");
        assert!(!document.load_disk_change(&mut tool));
        assert!(!document.read_only && document.edit_warning().is_none());
        assert!(document.autosave.observe(revision, false, now));
        assert!(!save(&mut document));
        assert_eq!(load_recipe(&photo).unwrap(), Some(exposed(0.2)));
    }

    #[test]
    fn unsaved_edits_are_saved_once_a_newer_versions_sidecar_is_gone() {
        let folder = tempfile::tempdir().unwrap();
        let (mut document, mut sidecar) = open(folder.path());
        let mut tool = ActiveTool::default();
        let photo = document.photo_id();
        document.edits.set_discrete(exposed(0.2));
        let path = save_recipe(&photo, &exposed(0.5)).unwrap();
        let newer = fs::read_to_string(&path).unwrap().replacen(
            "\"format_version\": ",
            "\"format_version\": 9",
            1,
        );
        fs::write(&path, newer).unwrap();
        assert!(sidecar.check());
        assert!(!document.load_disk_change(&mut tool));
        assert!(document.read_only);

        fs::remove_file(&path).unwrap();
        assert!(sidecar.check(), "the document has to be told");
        assert!(!document.load_disk_change(&mut tool));
        assert!(!document.read_only && document.edit_warning().is_none());
        assert!(!save(&mut document));
        assert_eq!(load_recipe(&photo).unwrap(), Some(exposed(0.2)));
    }
}
