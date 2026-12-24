//! The snapshots of the open photo: named versions of its edit to go back to.
//!
//! They are kept in the photo's sidecar (see `rohditor_sidecar`), which the save worker
//! changes (see [`crate::persistence`]).

use std::cell::RefCell;

use super::OpenDocument;
use crate::tools::ActiveTool;
use rohditor_sidecar::{Snapshot, SnapshotList};

/// The listed snapshots, and which of them the current edit equals.
#[derive(Default)]
pub(super) struct Snapshots {
    list: SnapshotList,
    /// The recipe revision that was compared last and the ids that matched it.
    matched: RefCell<Option<(u64, Vec<u64>)>>,
}

impl From<SnapshotList> for Snapshots {
    fn from(list: SnapshotList) -> Self {
        Self {
            list,
            matched: RefCell::default(),
        }
    }
}

impl Snapshots {
    /// The ids of the snapshots that `matches` the recipe of `revision`, remembered until
    /// another revision is asked for.
    fn matching(&self, revision: u64, matches: impl FnMut(&&Snapshot) -> bool) -> Vec<u64> {
        let mut matched = self.matched.borrow_mut();
        if let Some((_, ids)) = matched.as_ref().filter(|(of, _)| *of == revision) {
            return ids.clone();
        }
        let ids: Vec<_> = (self.list.snapshots.iter().filter(matches))
            .map(|snapshot| snapshot.id)
            .collect();
        *matched = Some((revision, ids.clone()));
        ids
    }
}

impl OpenDocument {
    /// Oldest first.
    pub fn snapshots(&self) -> &[Snapshot] {
        &self.snapshots.list.snapshots
    }

    /// Why stored snapshots are not listed.
    pub fn snapshot_warnings(&self) -> &[String] {
        &self.snapshots.list.warnings
    }

    /// Read the photo's snapshots. Those that cannot be loaded are the document's warning,
    /// unless it has one about the whole sidecar.
    pub fn load_snapshots(&mut self) {
        let id = self.photo_id();
        let list = rohditor_sidecar::load_snapshots(&id).unwrap_or_else(|error| SnapshotList {
            warnings: vec![error.to_string()],
            ..SnapshotList::default()
        });
        if self.edit_warning.is_none() && self.warning.is_none() && !list.warnings.is_empty() {
            self.warning = Some(format!("Snapshots: {}", list.warnings.join("; ")));
        }
        self.set_snapshots(list);
    }

    /// Take over the photo's snapshots as a change left them on disk (see
    /// [`SaveWorker::change_snapshots`](crate::persistence::SaveWorker::change_snapshots)).
    pub fn set_snapshots(&mut self, list: SnapshotList) {
        self.snapshots = Snapshots::from(list);
    }

    /// The ids of the snapshots that hold the photo's current edit. Recipes with raster masks
    /// take a while to compare, so it is only done again when the edit or the list changed.
    pub fn current_snapshots(&self) -> Vec<u64> {
        let recipe = self.edits.recipe();
        self.snapshots
            .matching(self.edits.revision(), |snapshot| snapshot.recipe == *recipe)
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
    use crate::persistence::SnapshotChange;
    use crate::tools::{CropAspect, CropToolSession};

    fn document(path: &Path) -> OpenDocument {
        let mut document = OpenDocument::opening(1, path.to_owned(), default_recipe(None), None);
        document.load_snapshots();
        document
    }

    /// Change the stored snapshots as the save worker does.
    fn change(document: &mut OpenDocument, change: SnapshotChange) {
        let written = change.write(document.photo_id());
        document.set_snapshots(written.result.unwrap());
    }

    fn create(document: &mut OpenDocument, name: &str) {
        let recipe = Box::new(document.edits.recipe().clone());
        let name = name.to_owned();
        change(document, SnapshotChange::Add { name, recipe });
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
        create(&mut opened, "Cropped");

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
        create(&mut document, "As opened");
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
        create(&mut document, "Work in progress");
        let id = document.snapshots()[0].id;
        expose(&mut document, 1.5);
        let recipe = Box::new(document.edits.recipe().clone());
        change(&mut document, SnapshotChange::Update { id, recipe });
        let name = "Bright".to_owned();
        change(&mut document, SnapshotChange::Rename { id, name });
        let snapshot = &document.snapshots()[0];
        assert_eq!((snapshot.id, snapshot.name.as_str()), (id, "Bright"));
        assert_eq!(snapshot.recipe.light.exposure_ev, 1.5);
        assert_eq!(document.edits.recipe().light.exposure_ev, 1.5);
        change(&mut document, SnapshotChange::Delete { id });
        assert!(document.snapshots().is_empty());
        assert_eq!(document.edits.recipe().light.exposure_ev, 1.5);
    }

    #[test]
    fn the_current_snapshots_follow_the_edit_and_the_list() {
        let folder = tempfile::tempdir().unwrap();
        let mut document = document(&folder.path().join("a.arw"));
        assert!(document.current_snapshots().is_empty());
        create(&mut document, "As opened");
        let opened = document.snapshots()[0].id;
        assert_eq!(document.current_snapshots(), [opened], "the list changed");
        expose(&mut document, 1.0);
        assert!(document.current_snapshots().is_empty(), "the edit changed");
        create(&mut document, "Bright");
        let bright = document.snapshots()[1].id;
        assert_eq!(document.current_snapshots(), [bright]);
        assert!(document.edits.undo());
        assert_eq!(document.current_snapshots(), [opened]);
        change(&mut document, SnapshotChange::Delete { id: opened });
        assert!(document.current_snapshots().is_empty());
    }

    #[test]
    fn snapshots_are_compared_once_for_each_revision() {
        let snapshot = Snapshot {
            id: 3,
            name: "Only".to_owned(),
            saved_at: 1,
            recipe: default_recipe(None),
        };
        let snapshots = Snapshots::from(SnapshotList {
            snapshots: vec![snapshot],
            warnings: Vec::new(),
        });
        let mut compared = 0;
        for revision in [5, 5, 6, 6] {
            let ids = snapshots.matching(revision, |_| {
                compared += 1;
                true
            });
            assert_eq!(ids, [3]);
        }
        assert_eq!(compared, 2);
    }

    #[test]
    fn a_broken_snapshot_warns_and_the_photo_opens() {
        let folder = tempfile::tempdir().unwrap();
        let path = folder.path().join("a.arw");
        let sidecar =
            rohditor_sidecar::sidecar_path(&rohditor_sidecar::PhotoId::original(&path)).unwrap();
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
