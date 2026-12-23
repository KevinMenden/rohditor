//! Changes to the stored snapshots of a photo. A sidecar full of raster masks takes up to a
//! second to rewrite, so they run on the save worker.

use rohditor_edit::EditRecipe;
use rohditor_sidecar::{
    PhotoId, SnapshotList, add_snapshot, delete_snapshot, rename_snapshot, replace_snapshot,
};

/// One change to the snapshots of a photo.
#[derive(Debug)]
pub enum SnapshotChange {
    /// Store the recipe as a new snapshot.
    Add {
        name: String,
        recipe: Box<EditRecipe>,
    },
    Rename {
        id: u64,
        name: String,
    },
    /// Store the recipe in place of the one the snapshot holds.
    Update {
        id: u64,
        recipe: Box<EditRecipe>,
    },
    Delete {
        id: u64,
    },
}

/// What became of a [`SnapshotChange`].
#[derive(Debug)]
pub struct SnapshotResult {
    pub photo: PhotoId,
    /// All snapshots of the photo after the change, or why it was not made.
    pub result: Result<SnapshotList, String>,
}

impl SnapshotChange {
    /// Make the change in the photo's sidecar.
    pub(crate) fn write(self, photo: PhotoId) -> SnapshotResult {
        let result = match self {
            Self::Add { name, recipe } => add_snapshot(&photo, &name, &recipe),
            Self::Rename { id, name } => rename_snapshot(&photo, id, &name),
            Self::Update { id, recipe } => replace_snapshot(&photo, id, &recipe),
            Self::Delete { id } => delete_snapshot(&photo, id),
        };
        SnapshotResult {
            photo,
            result: result.map_err(|error| error.to_string()),
        }
    }
}

#[cfg(test)]
// Tests unwrap freely; a failure panics with a useful backtrace anyway.
#[allow(clippy::unwrap_used)]
mod tests {
    use std::sync::Arc;
    use std::sync::atomic::{AtomicUsize, Ordering};

    use rohditor_sidecar::{load_recipe, load_snapshots, sidecar_path};

    use super::super::{SaveJob, SaveWorker};
    use super::*;
    use crate::disk_edit::DiskEdit;

    fn exposed(exposure_ev: f32) -> EditRecipe {
        let mut recipe = EditRecipe::default();
        recipe.light.exposure_ev = exposure_ev;
        recipe
    }

    fn add(name: &str, exposure_ev: f32) -> SnapshotChange {
        SnapshotChange::Add {
            name: name.to_owned(),
            recipe: Box::new(exposed(exposure_ev)),
        }
    }

    #[test]
    fn changes_are_written_in_order_beside_a_recipe_save_and_wake_for_each() {
        let folder = tempfile::tempdir().unwrap();
        let source = folder.path().join("photo.ARW");
        let photo = PhotoId::original(&source);
        let wakes = Arc::new(AtomicUsize::new(0));
        let counted = Arc::clone(&wakes);
        let mut worker = SaveWorker::new(Arc::new(move || {
            counted.fetch_add(1, Ordering::Relaxed);
        }))
        .unwrap();
        worker
            .change_snapshots(photo.clone(), add("First", 1.0))
            .unwrap();
        let job = SaveJob {
            document_id: 1,
            revision: 1,
            source,
            copy: None,
            recipe: exposed(0.5),
            disk: DiskEdit::default(),
        };
        worker.enqueue(job, false).unwrap();
        worker
            .change_snapshots(photo.clone(), add("Second", 2.0))
            .unwrap();
        // The changes requested before are finished first.
        worker.shutdown();

        let results: Vec<_> = worker.try_snapshot_results().collect();
        let counts = results
            .iter()
            .map(|done| done.result.as_ref().unwrap().snapshots.len());
        assert_eq!(counts.collect::<Vec<_>>(), [1, 2]);
        assert_eq!(wakes.load(Ordering::Relaxed), 3);
        assert_eq!(load_snapshots(&photo).unwrap().snapshots.len(), 2);
        assert_eq!(load_recipe(&photo).unwrap(), Some(exposed(0.5)));
    }

    #[test]
    fn a_failed_write_is_reported_and_leaves_the_file_alone() {
        let folder = tempfile::tempdir().unwrap();
        let photo = PhotoId::original(folder.path().join("photo.ARW"));
        let sidecar = sidecar_path(&photo).unwrap();
        std::fs::write(&sidecar, b"not json").unwrap();
        let mut worker = SaveWorker::new(crate::wake::noop()).unwrap();
        worker
            .change_snapshots(photo.clone(), add("First", 1.0))
            .unwrap();
        worker.shutdown();
        let done = worker.try_snapshot_results().next().unwrap();
        assert_eq!(done.photo, photo);
        assert!(done.result.unwrap_err().contains("could not parse"));
        assert_eq!(std::fs::read(&sidecar).unwrap(), b"not json");
    }
}
