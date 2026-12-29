//! The **Conflict copies** of a photo: finding them, trading places with one, and deleting them.

use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::time::SystemTime;

use rohditor_edit::EditRecipe;

use super::{
    SidecarError, SidecarParts, lock_sidecars, read_parts, sidecar_path, validate_recipe,
    write_project,
};
use crate::{PhotoId, conflict_copy_path, parse_conflict_copy_name, storage};

/// The conflict copies beside the sidecar of a photo or virtual copy, the oldest file first.
pub fn list_conflict_copies(id: &PhotoId) -> Result<Vec<PathBuf>, SidecarError> {
    let sidecar = sidecar_path(id)?;
    let read_error = |source| SidecarError::Read {
        path: sidecar.clone(),
        source,
    };
    let (Some(folder), Some(name)) = (sidecar.parent(), sidecar.file_name()) else {
        return Ok(Vec::new());
    };
    let mut copies = Vec::new();
    for entry in fs::read_dir(folder).map_err(read_error)? {
        let entry = entry.map_err(read_error)?;
        let source = entry
            .file_name()
            .to_str()
            .and_then(parse_conflict_copy_name);
        if source.is_some_and(|source| source.as_str() == name) {
            let modified = (entry.metadata())
                .and_then(|metadata| metadata.modified())
                .unwrap_or(SystemTime::UNIX_EPOCH);
            copies.push((modified, entry.path()));
        }
    }
    copies.sort();
    Ok(copies.into_iter().map(|(_, path)| path).collect())
}

/// Let the oldest conflict copy of a photo and its sidecar trade places, so that doing it again
/// leads back, by way of the other copies if there are several. The former sidecar becomes a
/// conflict copy of `device`. Returns whether there was a conflict copy.
///
/// The marks and snapshots of each file stay where they are. After a **Sidecar merge** the sidecar
/// has those of both sides, and only the conflict copy has the other version of a snapshot that both
/// changed. A conflict copy that a sync app of others left was never merged, so it may have marks
/// and snapshots that the sidecar lacks.
pub fn use_conflict_copy(id: &PhotoId, device: &str) -> Result<bool, SidecarError> {
    let sidecar = sidecar_path(id)?;
    let _writing = lock_sidecars();
    let Some(copy) = list_conflict_copies(id)?.into_iter().next() else {
        return Ok(false);
    };
    let current = read_parts(&sidecar)?;
    let other = read_parts(&copy)?;
    if let Some(recipe) = &other.recipe {
        validate_recipe(&copy, recipe)?;
    }
    let mut library = current.library.clone();
    library.metadata = other.library.metadata;
    let used = SidecarParts {
        recipe: other.recipe,
        library,
        snapshots: current.snapshots,
    };
    let former = SidecarParts {
        recipe: current.recipe,
        library: current.library,
        snapshots: other.snapshots,
    };
    // In this order, so that both versions are always in some file.
    let kept = write_conflict_copy(&sidecar, device, former)?;
    if let Err(error) = write_project(&sidecar, used) {
        let _ = fs::remove_file(kept);
        return Err(error);
    }
    remove(&copy)?;
    Ok(true)
}

/// Delete the conflict copies of a photo, because the user keeps the version in its sidecar.
///
/// Somebody else, such as a sync, may have changed the files since the user saw them. So nothing is
/// deleted unless there are `known` conflict copies and `is_shown` says that the recipe in the
/// sidecar is the one the user sees. Returns whether they were deleted.
pub fn delete_conflict_copies(
    id: &PhotoId,
    known: usize,
    is_shown: impl FnOnce(Option<&EditRecipe>) -> bool,
) -> Result<bool, SidecarError> {
    let sidecar = sidecar_path(id)?;
    let _writing = lock_sidecars();
    let copies = list_conflict_copies(id)?;
    if copies.len() != known || !is_shown(read_parts(&sidecar)?.recipe.as_ref()) {
        return Ok(false);
    }
    copies.iter().try_for_each(|path| remove(path))?;
    Ok(true)
}

/// Write a new conflict copy under the first free name.
fn write_conflict_copy(
    sidecar: &Path,
    device: &str,
    parts: SidecarParts,
) -> Result<PathBuf, SidecarError> {
    let bytes = parts.into_json(sidecar)?;
    let paths = (1..).map_while(|number| conflict_copy_path(sidecar, device, number));
    for path in paths {
        match storage::write_new(&path, &bytes) {
            Ok(()) => return Ok(path),
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {}
            Err(source) => return Err(SidecarError::Write { path, source }),
        }
    }
    Err(SidecarError::InvalidSourcePath {
        raw_file: sidecar.to_owned(),
    })
}

/// Delete `path`, or do nothing if it is gone already.
pub(super) fn remove(path: &Path) -> Result<(), SidecarError> {
    match fs::remove_file(path) {
        Err(source) if source.kind() != io::ErrorKind::NotFound => Err(SidecarError::Write {
            path: path.to_owned(),
            source,
        }),
        _ => Ok(()),
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use super::super::{
        add_snapshot, load_marks, load_recipe, load_snapshots, save_recipe, update_marks,
    };
    use super::*;
    use crate::marks::MarksChange;

    fn exposed(exposure_ev: f32) -> EditRecipe {
        let mut recipe = EditRecipe::default();
        recipe.light.exposure_ev = exposure_ev;
        recipe
    }

    /// Give `photo` a conflict copy that is `age` seconds old.
    fn add_copy(photo: &PhotoId, device: &str, exposure_ev: f32, age: u64) {
        let folder = tempfile::tempdir().expect("scratch folder");
        let other = PhotoId::original(folder.path().join("a.ARW"));
        let written = save_recipe(&other, &exposed(exposure_ev)).expect("save");
        let sidecar = sidecar_path(photo).expect("path");
        let copy = conflict_copy_path(&sidecar, device, 1).expect("path");
        fs::copy(written, &copy).expect("copy");
        let file = fs::File::options().write(true).open(copy).expect("open");
        file.set_modified(SystemTime::now() - Duration::from_secs(age))
            .expect("set the time");
    }

    fn exposure(photo: &PhotoId) -> f32 {
        let recipe = load_recipe(photo).expect("load").expect("an edit");
        recipe.light.exposure_ev
    }

    #[test]
    fn the_versions_trade_places_until_one_is_kept() {
        let folder = tempfile::tempdir().expect("scratch folder");
        let photo = PhotoId::original(folder.path().join("a.ARW"));
        let copy = PhotoId::virtual_copy(folder.path().join("a.ARW"), 2);
        save_recipe(&photo, &exposed(1.0)).expect("save");
        save_recipe(&copy, &exposed(5.0)).expect("save");
        assert!(!use_conflict_copy(&photo, "phone").expect("no conflict"));
        add_copy(&copy, "laptop", 4.0, 90);
        add_copy(&photo, "laptop", 2.0, 60);
        add_copy(&photo, "tablet", 3.0, 30);
        update_marks(&photo, |marks| marks.with(MarksChange::Rating(4))).expect("rate");
        add_snapshot(&photo, "Mine", &exposed(0.5)).expect("snapshot");

        let mut seen = Vec::new();
        for _ in 0..3 {
            // File times can be too coarse to order quick writes.
            std::thread::sleep(Duration::from_millis(20));
            assert!(use_conflict_copy(&photo, "phone").expect("use"));
            seen.push(exposure(&photo));
            assert_eq!(list_conflict_copies(&photo).expect("list").len(), 2);
            assert_eq!(load_marks(&photo).expect("marks").rating, 4);
            assert_eq!(load_snapshots(&photo).expect("load").snapshots.len(), 1);
        }
        assert_eq!(seen, [2.0, 3.0, 1.0]);

        let shown = exposed(1.0);
        let delete = |known, shown: &EditRecipe| {
            delete_conflict_copies(&photo, known, |recipe| recipe == Some(shown)).expect("delete")
        };
        assert!(!delete(1, &shown), "there is one more than the user knows");
        assert!(!delete(2, &exposed(2.0)), "the sidecar holds another edit");
        assert_eq!(list_conflict_copies(&photo).expect("list").len(), 2);
        assert!(delete(2, &shown));
        assert!(list_conflict_copies(&photo).expect("list").is_empty());
        assert_eq!(exposure(&photo), 1.0);
        assert_eq!(list_conflict_copies(&copy).expect("list").len(), 1);
    }

    #[test]
    fn the_file_of_a_sync_app_is_a_version_like_any_other() {
        let folder = tempfile::tempdir().expect("scratch folder");
        let photo = PhotoId::original(folder.path().join("a.ARW"));
        let sidecar = save_recipe(&photo, &exposed(2.0)).expect("save");
        let theirs = (folder.path()).join("a.ARW-laptop-safeBackup-0001.rohdit");
        fs::rename(sidecar, &theirs).expect("make it a conflict file");
        save_recipe(&photo, &exposed(1.0)).expect("save");

        assert!(use_conflict_copy(&photo, "desktop").expect("use"));
        assert_eq!(exposure(&photo), 2.0);
        assert!(!theirs.exists(), "it is the sidecar now");
        let copies = list_conflict_copies(&photo).expect("list");
        assert_eq!(
            copies,
            [folder.path().join("a.ARW.conflict-desktop.rohdit")]
        );

        fs::rename(&copies[0], &theirs).expect("make it a conflict file");
        let shown = exposed(2.0);
        assert!(delete_conflict_copies(&photo, 1, |recipe| recipe == Some(&shown)).expect("keep"));
        assert!(!theirs.exists());
        assert_eq!(exposure(&photo), 2.0);
    }

    #[test]
    fn a_snapshot_that_only_the_other_version_has_is_never_lost() {
        let folder = tempfile::tempdir().expect("scratch folder");
        let photo = PhotoId::original(folder.path().join("a.ARW"));
        // Both have the id 1.
        add_snapshot(&photo, "Theirs", &exposed(2.0)).expect("snapshot");
        let sidecar = sidecar_path(&photo).expect("path");
        let copy = conflict_copy_path(&sidecar, "laptop", 1).expect("path");
        fs::rename(&sidecar, copy).expect("make it a conflict copy");
        add_snapshot(&photo, "Ours", &exposed(1.0)).expect("snapshot");

        for _ in 0..2 {
            assert!(use_conflict_copy(&photo, "phone").expect("use"));
            let ours = load_snapshots(&photo).expect("load").snapshots;
            assert_eq!(ours[0].name, "Ours");
            let copies = list_conflict_copies(&photo).expect("list");
            let text = fs::read_to_string(&copies[0]).expect("read");
            assert!(text.contains("Theirs"));
        }
    }

    #[test]
    fn nothing_changes_when_a_version_cannot_be_read() {
        let folder = tempfile::tempdir().expect("scratch folder");
        let photo = PhotoId::original(folder.path().join("a.ARW"));
        let path = save_recipe(&photo, &exposed(1.0)).expect("save");
        let copy = conflict_copy_path(&path, "laptop", 1).expect("path");
        let invalid = (fs::read_to_string(&path).expect("read"))
            .replace("\"exposure_ev\": 1.0", "\"exposure_ev\": 99.0");
        assert!(invalid.contains("99.0"));
        for damaged in ["half a file", r#"{"format_version":9999}"#, &invalid] {
            fs::write(&copy, damaged).expect("write");
            assert!(use_conflict_copy(&photo, "phone").is_err());
            assert_eq!(exposure(&photo), 1.0);
            assert_eq!(
                list_conflict_copies(&photo).expect("list"),
                std::slice::from_ref(&copy)
            );
        }
    }
}
