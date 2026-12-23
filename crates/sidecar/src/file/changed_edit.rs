//! Saving an edit whose sidecar somebody else may have changed meanwhile, such as a cloud drive
//! that brought the edit of another device.

use std::path::PathBuf;

use rohditor_edit::EditRecipe;
use tracing::warn;

use super::{
    SidecarError, lock_sidecars, read_project, replace_recipe, sidecar_path, validate_recipe,
};
use crate::PhotoId;

/// The name of the snapshot that keeps an edit found on disk.
pub const CHANGED_EDIT_NAME: &str = "Changed on disk";

/// What [`save_recipe_over`] did.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SavedRecipe {
    /// The sidecar that was written.
    pub path: PathBuf,
    /// The sidecar held an edit the caller did not know, which is now a snapshot named
    /// [`CHANGED_EDIT_NAME`].
    pub kept_other: bool,
}

/// Save `recipe` like [`super::save_recipe`], but lose no edit that somebody else saved. `known`
/// is the recipe the caller last read from or wrote to the sidecar. If the sidecar holds another
/// one, that becomes a snapshot of the photo, also beyond [`super::MAX_SNAPSHOTS`].
pub fn save_recipe_over(
    id: &PhotoId,
    recipe: &EditRecipe,
    known: Option<&EditRecipe>,
) -> Result<SavedRecipe, SidecarError> {
    let path = sidecar_path(id)?;
    validate_recipe(&path, recipe)?;
    let _writing = lock_sidecars();
    let on_disk = match read_project(&path) {
        Ok(project) => project.and_then(|project| project.recipe),
        Err(error @ (SidecarError::Read { .. } | SidecarError::NewerVersion { .. })) => {
            return Err(error);
        }
        Err(error) => {
            warn!(%error, "replacing a sidecar whose edit could not be read");
            None
        }
    };
    let other = on_disk
        .filter(|on_disk| on_disk != recipe && Some(on_disk) != known)
        .filter(|on_disk| on_disk.validate().is_ok());
    replace_recipe(&path, recipe, other.as_ref())?;
    Ok(SavedRecipe {
        path,
        kept_other: other.is_some(),
    })
}

#[cfg(test)]
// Tests unwrap freely; a failure panics with a useful backtrace anyway.
#[allow(clippy::unwrap_used)]
mod tests {
    use std::fs;

    use super::super::{MAX_SNAPSHOTS, add_snapshot, load_recipe, load_snapshots, save_recipe};
    use super::*;

    fn exposed(exposure_ev: f32) -> EditRecipe {
        let mut recipe = EditRecipe::default();
        recipe.light.exposure_ev = exposure_ev;
        recipe
    }

    #[test]
    fn a_known_edit_is_replaced_and_another_becomes_a_snapshot() {
        let folder = tempfile::tempdir().unwrap();
        let photo = PhotoId::original(folder.path().join("photo.ARW"));
        let [first, second, theirs, ours] = [0.1, 0.2, 0.3, 0.4].map(exposed);

        assert!(!save_recipe_over(&photo, &first, None).unwrap().kept_other);
        let saved = save_recipe_over(&photo, &second, Some(&first)).unwrap();
        assert!(!saved.kept_other);
        assert!(load_snapshots(&photo).unwrap().snapshots.is_empty());

        save_recipe(&photo, &theirs).unwrap();
        // The same edit from both sides needs no snapshot.
        let same = save_recipe_over(&photo, &theirs, Some(&second)).unwrap();
        assert!(!same.kept_other);
        let saved = save_recipe_over(&photo, &ours, Some(&second)).unwrap();
        assert!(saved.kept_other);
        assert_eq!(load_recipe(&photo).unwrap(), Some(ours));
        let snapshots = load_snapshots(&photo).unwrap().snapshots;
        assert_eq!(snapshots.len(), 1);
        assert_eq!(snapshots[0].name, CHANGED_EDIT_NAME);
        assert_eq!(snapshots[0].recipe, theirs);
    }

    #[test]
    fn the_other_edit_is_kept_even_with_all_snapshots_taken() {
        let folder = tempfile::tempdir().unwrap();
        let photo = PhotoId::original(folder.path().join("photo.ARW"));
        for _ in 0..MAX_SNAPSHOTS {
            add_snapshot(&photo, "Mine", &exposed(1.0)).unwrap();
        }
        save_recipe(&photo, &exposed(0.3)).unwrap();
        assert!(
            save_recipe_over(&photo, &exposed(0.4), None)
                .unwrap()
                .kept_other
        );
        let snapshots = load_snapshots(&photo).unwrap().snapshots;
        assert_eq!(snapshots.len(), MAX_SNAPSHOTS + 1);
        assert_eq!(snapshots[MAX_SNAPSHOTS].recipe, exposed(0.3));
    }

    #[test]
    fn a_missing_or_damaged_sidecar_is_written_anew() {
        let folder = tempfile::tempdir().unwrap();
        let photo = PhotoId::original(folder.path().join("photo.ARW"));
        let path = save_recipe(&photo, &exposed(0.1)).unwrap();
        for change in [
            fs::remove_file as fn(PathBuf) -> std::io::Result<()>,
            |path| fs::write(path, "{"),
        ] {
            change(path.clone()).unwrap();
            let saved = save_recipe_over(&photo, &exposed(0.2), Some(&exposed(0.1))).unwrap();
            assert!(!saved.kept_other);
            assert_eq!(load_recipe(&photo).unwrap(), Some(exposed(0.2)));
        }
    }

    #[test]
    fn an_edit_reads_back_exactly_as_it_was_saved() {
        let folder = tempfile::tempdir().unwrap();
        let photo = PhotoId::original(folder.path().join("photo.ARW"));
        let mut recipe = exposed(0.1 + 0.2);
        // About one in six is off by a bit without the `float_roundtrip` feature of `serde_json`.
        for step in 1..200 {
            recipe.geometry.straighten_degrees = f64::from(step) / 7.0 / 1.1;
            save_recipe(&photo, &recipe).unwrap();
            assert_eq!(load_recipe(&photo).unwrap().as_ref(), Some(&recipe));
        }
    }
}
