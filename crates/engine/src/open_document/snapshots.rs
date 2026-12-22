//! The snapshots of the open photo: named versions of its edit to go back to.
//!
//! They are kept in the photo's sidecar (see `persistence`), which every change writes at once.

use rohditor_catalog::PhotoId;

use super::OpenDocument;
use crate::persistence::{self, Snapshot, SnapshotError, SnapshotList};
use crate::tools::ActiveTool;

impl OpenDocument {
    /// Oldest first.
    pub fn snapshots(&self) -> &[Snapshot] {
        &self.snapshots.snapshots
    }

    /// Why stored snapshots are not listed.
    pub fn snapshot_warnings(&self) -> &[String] {
        &self.snapshots.warnings
    }

    /// Read the photo's snapshots. Those that cannot be loaded are the document's warning,
    /// unless it has one about the whole sidecar.
    pub fn load_snapshots(&mut self) {
        let id = PhotoId::original(&self.path);
        self.snapshots = persistence::load_snapshots(&id).unwrap_or_else(|error| SnapshotList {
            warnings: vec![error.to_string()],
            ..SnapshotList::default()
        });
        if self.warning.is_none() && !self.snapshots.warnings.is_empty() {
            self.warning = Some(format!("Snapshots: {}", self.snapshots.warnings.join("; ")));
        }
    }

    /// Save the current edit as a new snapshot.
    pub fn create_snapshot(&mut self, name: &str) -> Result<(), SnapshotError> {
        let id = PhotoId::original(&self.path);
        self.snapshots = persistence::add_snapshot(&id, name, self.edits.recipe())?;
        Ok(())
    }

    pub fn rename_snapshot(&mut self, id: u64, name: &str) -> Result<(), SnapshotError> {
        let photo = PhotoId::original(&self.path);
        self.snapshots = persistence::rename_snapshot(&photo, id, name)?;
        Ok(())
    }

    /// Store the current edit in the snapshot, in place of the one it holds.
    pub fn update_snapshot(&mut self, id: u64) -> Result<(), SnapshotError> {
        let photo = PhotoId::original(&self.path);
        self.snapshots = persistence::replace_snapshot(&photo, id, self.edits.recipe())?;
        Ok(())
    }

    pub fn delete_snapshot(&mut self, id: u64) -> Result<(), SnapshotError> {
        let photo = PhotoId::original(&self.path);
        self.snapshots = persistence::delete_snapshot(&photo, id)?;
        Ok(())
    }

    /// Go back to a snapshot as one undo step. It restores the whole recipe, the crop and the
    /// masks included, so what `tool` drafted goes. Returns whether the recipe changed, and
    /// says so if not.
    #[must_use = "the caller must queue a preview"]
    pub fn apply_snapshot(&mut self, id: u64, tool: &mut ActiveTool) -> bool {
        let Some(snapshot) = self.snapshots().iter().find(|snapshot| snapshot.id == id) else {
            return false;
        };
        let (name, recipe) = (snapshot.name.clone(), snapshot.recipe.clone());
        let changed = tool.reset(&mut self.edits, recipe);
        if !changed {
            self.notice = Some(format!("\"{name}\" is the current edit already"));
        }
        changed
    }
}

#[cfg(test)]
// Tests unwrap freely; a failure panics with a useful backtrace anyway.
#[allow(clippy::unwrap_used)]
mod tests {
    use std::path::Path;

    use rohditor_core::default_recipe;
    use rohditor_edit::NormalizedCropRect;

    use super::*;
    use crate::tools::{CropAspect, CropToolSession};

    fn document(path: &Path) -> OpenDocument {
        let mut document = OpenDocument::opening(1, path.to_owned(), default_recipe(None), None);
        document.load_snapshots();
        document
    }

    fn expose(document: &mut OpenDocument, exposure_ev: f32) {
        let mut next = document.edits.recipe().clone();
        next.light.exposure_ev = exposure_ev;
        assert!(document.edits.set_discrete(next));
    }

    #[test]
    fn a_snapshot_survives_reopening_and_is_applied_as_one_undo_step() {
        let folder = tempfile::tempdir().unwrap();
        let path = folder.path().join("a.arw");
        let mut opened = document(&path);
        let mut next = opened.edits.recipe().clone();
        next.light.exposure_ev = 1.0;
        next.geometry.crop = Some(NormalizedCropRect {
            left: 0.1,
            top: 0.0,
            right: 0.7,
            bottom: 0.9,
        });
        assert!(opened.edits.set_discrete(next.clone()));
        opened.create_snapshot("Cropped").unwrap();

        // The edit itself was never saved.
        let mut reopened = document(&path);
        let id = reopened.snapshots()[0].id;
        expose(&mut reopened, -0.5);
        let before = reopened.edits.recipe().clone();
        let mut tool = ActiveTool::default();
        assert!(reopened.apply_snapshot(id, &mut tool));
        assert_eq!(reopened.edits.recipe(), &next, "the crop too");
        assert!(!reopened.apply_snapshot(id, &mut tool), "nothing to change");
        assert!(reopened.notice.is_some(), "it says so");
        assert!(reopened.edits.undo());
        assert_eq!(reopened.edits.recipe(), &before);
    }

    #[test]
    fn a_drafted_crop_does_not_outlive_the_snapshot() {
        let folder = tempfile::tempdir().unwrap();
        let mut document = document(&folder.path().join("a.arw"));
        document.create_snapshot("As opened").unwrap();
        let id = document.snapshots()[0].id;
        expose(&mut document, 1.0);
        let mut crop = CropToolSession::new(None, 6000, 4000);
        crop.set_aspect(CropAspect::Square);
        let mut tool = ActiveTool::Crop(crop);
        assert!(tool.is_modified());
        assert!(document.apply_snapshot(id, &mut tool));
        assert!(!tool.is_modified());
        assert_eq!(document.edits.recipe().light.exposure_ev, 0.0);
    }

    #[test]
    fn updating_stores_the_current_edit_and_leaves_it_alone() {
        let folder = tempfile::tempdir().unwrap();
        let mut document = document(&folder.path().join("a.arw"));
        document.create_snapshot("Work in progress").unwrap();
        let id = document.snapshots()[0].id;
        expose(&mut document, 1.5);
        document.update_snapshot(id).unwrap();
        document.rename_snapshot(id, "Bright").unwrap();
        let snapshot = &document.snapshots()[0];
        assert_eq!((snapshot.id, snapshot.name.as_str()), (id, "Bright"));
        assert_eq!(snapshot.recipe.light.exposure_ev, 1.5);
        assert_eq!(document.edits.recipe().light.exposure_ev, 1.5);
        document.delete_snapshot(id).unwrap();
        assert!(document.snapshots().is_empty());
        assert_eq!(document.edits.recipe().light.exposure_ev, 1.5);
    }

    #[test]
    fn a_broken_snapshot_warns_and_the_photo_opens() {
        let folder = tempfile::tempdir().unwrap();
        let path = folder.path().join("a.arw");
        let sidecar = persistence::sidecar_path(&PhotoId::original(&path)).unwrap();
        std::fs::write(
            sidecar,
            br#"{"format_version":1,"snapshots":[{"id":1,"name":"Odd"}]}"#,
        )
        .unwrap();
        let document = document(&path);
        assert!(document.snapshots().is_empty());
        assert!(document.warning.unwrap().contains("\"Odd\""));
    }
}
