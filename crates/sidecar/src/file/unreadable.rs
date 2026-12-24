//! Copies of sidecars that cannot be read, kept before an edit is saved over them. Most of such a
//! file may be intact, as when a cloud drive had copied only half of it.

use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use super::SidecarError;
use crate::storage;

/// How the name of an **Unreadable copy** ends. It follows the sidecar's whole name, so that the
/// file is not taken for a sidecar.
pub const UNREADABLE_SUFFIX: &str = ".unreadable";

/// Keep `bytes`, the contents of the sidecar at `sidecar`, in a file of their own beside it and
/// return its path. A copy that is there already is never replaced, and is enough if it holds the
/// same: a save that is tried again makes no second one.
pub(super) fn keep_copy(sidecar: &Path, bytes: &[u8]) -> Result<PathBuf, SidecarError> {
    let failed = |source| SidecarError::KeepUnreadable {
        path: sidecar.to_owned(),
        source,
    };
    let mut number = 1;
    loop {
        let path = copy_path(sidecar, number);
        match storage::write_new(&path, bytes) {
            Ok(()) => return Ok(path),
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {
                if fs::read(&path).is_ok_and(|kept| kept == bytes) {
                    return Ok(path);
                }
                number += 1;
            }
            Err(error) => return Err(failed(error)),
        }
    }
}

/// The path of the `number`th copy, from 1.
fn copy_path(sidecar: &Path, number: u32) -> PathBuf {
    let mut name = sidecar.as_os_str().to_owned();
    if number > 1 {
        name.push(format!(".{number}"));
    }
    name.push(UNREADABLE_SUFFIX);
    name.into()
}

#[cfg(test)]
// Tests unwrap freely; a failure panics with a useful backtrace anyway.
#[allow(clippy::unwrap_used)]
mod tests {
    use rohditor_edit::EditRecipe;

    use super::super::{
        add_snapshot, list_copies, load_edit, load_marks, load_recipe, load_snapshots, save_recipe,
        save_recipe_over, sidecar_path, update_marks,
    };
    use super::*;
    use crate::PhotoId;
    use crate::marks::MarksChange;

    fn exposed(exposure_ev: f32) -> EditRecipe {
        let mut recipe = EditRecipe::default();
        recipe.light.exposure_ev = exposure_ev;
        recipe
    }

    /// The names of the files in `folder`, sorted.
    fn names(folder: &Path) -> Vec<String> {
        let mut names: Vec<_> = (fs::read_dir(folder).unwrap())
            .map(|entry| entry.unwrap().file_name().into_string().unwrap())
            .collect();
        names.sort();
        names
    }

    #[test]
    fn a_damaged_sidecar_is_kept_before_an_edit_replaces_it() {
        type Save = fn(&PhotoId, &EditRecipe) -> Result<(), SidecarError>;
        let saves: [Save; 2] = [
            |photo, recipe| save_recipe(photo, recipe).map(drop),
            |photo, recipe| save_recipe_over(photo, recipe, None).map(drop),
        ];
        for save in saves {
            let folder = tempfile::tempdir().unwrap();
            let photo = PhotoId::original(folder.path().join("photo.ARW"));
            let path = save_recipe(&photo, &exposed(0.5)).unwrap();
            // Only the first half of the file arrived.
            let mut damaged = fs::read(&path).unwrap();
            damaged.truncate(damaged.len() / 2);
            fs::write(&path, &damaged).unwrap();

            save(&photo, &exposed(0.75)).unwrap();
            assert_eq!(load_recipe(&photo).unwrap(), Some(exposed(0.75)));
            let kept = folder.path().join("photo.ARW.rohdit.unreadable");
            assert_eq!(fs::read(&kept).unwrap(), damaged);

            // Saving over the readable file keeps nothing more.
            save(&photo, &exposed(1.0)).unwrap();
            assert_eq!(
                names(folder.path()),
                ["photo.ARW.rohdit", "photo.ARW.rohdit.unreadable"]
            );
        }
    }

    #[test]
    fn an_invalid_recipe_is_kept_and_the_rest_is_carried_over() {
        let folder = tempfile::tempdir().unwrap();
        let photo = PhotoId::original(folder.path().join("photo.ARW"));
        let path = save_recipe(&photo, &exposed(0.5)).unwrap();
        update_marks(&photo, |marks| marks.with(MarksChange::Rating(3))).unwrap();
        add_snapshot(&photo, "First", &exposed(0.25)).unwrap();
        let mut sidecar: serde_json::Value =
            serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
        sidecar["recipe"]["light"]["exposure_ev"] = 1000.into();
        let invalid = sidecar.to_string();
        fs::write(&path, &invalid).unwrap();
        assert!(load_edit(&photo).unwrap_err().is_unreadable_edit());

        save_recipe(&photo, &exposed(0.75)).unwrap();
        assert_eq!(load_recipe(&photo).unwrap(), Some(exposed(0.75)));
        assert_eq!(load_marks(&photo).unwrap().rating, 3);
        assert_eq!(load_snapshots(&photo).unwrap().snapshots.len(), 1);
        let kept = fs::read_to_string(copy_path(&path, 1)).unwrap();
        assert_eq!(kept, invalid);
    }

    #[test]
    fn every_damaged_file_of_a_photo_is_kept_once() {
        let folder = tempfile::tempdir().unwrap();
        let photo = PhotoId::virtual_copy(folder.path().join("photo.ARW"), 2);
        let path = sidecar_path(&photo).unwrap();
        for damaged in ["{\"first", "not JSON", "{\"first", ""] {
            fs::write(&path, damaged).unwrap();
            save_recipe(&photo, &exposed(0.75)).unwrap();
        }
        assert_eq!(
            names(folder.path()),
            [
                "photo.ARW.copy-2.rohdit",
                "photo.ARW.copy-2.rohdit.2.unreadable",
                "photo.ARW.copy-2.rohdit.3.unreadable",
                "photo.ARW.copy-2.rohdit.unreadable",
            ]
        );
        let kept = [1, 2, 3].map(|number| fs::read_to_string(copy_path(&path, number)).unwrap());
        assert_eq!(kept, ["{\"first", "not JSON", ""]);
        // None of them is a virtual copy.
        assert_eq!(list_copies(photo.path()), [photo]);
    }

    #[test]
    fn a_sidecar_whose_copy_cannot_be_written_is_not_replaced() {
        let folder = tempfile::tempdir().unwrap();
        // With the suffix the name is longer than the 255 bytes a file system allows.
        let photo = PhotoId::original(folder.path().join("p".repeat(240)));
        let path = sidecar_path(&photo).unwrap();
        fs::write(&path, "{").unwrap();
        for error in [
            save_recipe(&photo, &exposed(0.75)).unwrap_err(),
            save_recipe_over(&photo, &exposed(0.75), None).unwrap_err(),
        ] {
            assert!(matches!(error, SidecarError::KeepUnreadable { .. }));
        }
        assert_eq!(fs::read(&path).unwrap(), b"{");
    }
}
