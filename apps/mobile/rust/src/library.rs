//! The photos of a folder of smart previews and sidecars.
//!
//! The folder looks like the one on the desktop without its RAW files, so a photo is known by the
//! name of a RAW file that is not there.

use std::collections::BTreeSet;
use std::ffi::OsStr;
use std::fs;
use std::io;
use std::path::Path;

use rohditor_core::{unedited_recipe, upstream_hash};
use rohditor_edit::EditRecipe;
use rohditor_sidecar::{
    PhotoId, SIDECAR_SUFFIX, load_edit, load_marks, parse_conflict_copy_name,
    parse_copy_sidecar_name,
};
use rohditor_smartpreview::{
    SMART_PREVIEW_SUFFIX, SmartPreviewMetadata, read_smart_preview_metadata, smart_preview_path,
};

use crate::api::{EditLock, Photo, SmartPreviewStatus};

pub(crate) fn photo_id(raw_file: String, copy: Option<u32>) -> PhotoId {
    PhotoId::from_copy(raw_file, copy)
}

/// Every photo and virtual copy with a smart preview or a sidecar, copies after their photo.
pub(crate) fn list(folder: &Path) -> io::Result<Vec<Photo>> {
    let mut found = BTreeSet::new();
    for entry in fs::read_dir(folder)? {
        let name = entry?.file_name();
        // A copy has only a sidecar of its own; its photo comes from other files.
        if let Some((raw_name, copy)) = parse_copy_sidecar_name(&name) {
            found.insert((raw_name, Some(copy)));
        } else if let Some(raw_name) = raw_name(&name) {
            found.insert((raw_name, None));
        }
    }
    Ok(found
        .into_iter()
        .map(|(raw_name, copy)| describe(&PhotoId::from_copy(folder.join(&raw_name), copy)))
        .collect())
}

/// The RAW file name that a smart preview or sidecar belongs to. `None` for other files, conflict
/// copies, and the hidden ones that a write leaves behind when it is interrupted.
fn raw_name(name: &OsStr) -> Option<String> {
    let name = name.to_str().filter(|name| !name.starts_with('.'))?;
    if parse_conflict_copy_name(name).is_some() {
        return None;
    }
    [SMART_PREVIEW_SUFFIX, SIDECAR_SUFFIX]
        .iter()
        .find_map(|suffix| name.strip_suffix(suffix))
        .map(str::to_owned)
}

fn describe(id: &PhotoId) -> Photo {
    // Like on the desktop, a sidecar that cannot be read shows its photo unmarked.
    let marks = load_marks(id).unwrap_or_default();
    let file_name = id.path().file_name().unwrap_or_default().to_string_lossy();
    Photo {
        raw_file: id.path().to_string_lossy().into_owned(),
        copy: id.copy(),
        name: match id.copy_label() {
            Some(copy) => format!("{file_name}, {copy}"),
            None => file_name.into_owned(),
        },
        rating: marks.rating,
        label: marks.label.map(Into::into),
        smart_preview: smart_preview_status(id),
    }
}

fn smart_preview_status(id: &PhotoId) -> SmartPreviewStatus {
    let Some(path) = smart_preview_path(id.path()).filter(|path| path.exists()) else {
        return SmartPreviewStatus::Missing;
    };
    let Ok(metadata) = read_smart_preview_metadata(&path) else {
        return SmartPreviewStatus::Unreadable;
    };
    if upstream_hash(&stored_edit(id, &metadata).recipe, &metadata.demosaic)
        == metadata.upstream_hash
    {
        SmartPreviewStatus::Current
    } else {
        SmartPreviewStatus::OutOfDate
    }
}

/// The edit to show for a photo or virtual copy.
#[derive(Debug, PartialEq)]
pub(crate) struct StoredEdit {
    pub(crate) recipe: EditRecipe,
    /// Why the edit must not be changed, if it must not.
    pub(crate) lock: Option<EditLock>,
}

/// The saved edit of a photo or virtual copy, or the one the desktop starts it with, whose noise
/// reduction the smart preview's `metadata` holds. Like on the
/// desktop, a sidecar that cannot be read shows its photo unedited. But the phone then does not
/// replace the file, because the damage may only be that of an interrupted copy or sync.
pub(crate) fn stored_edit(id: &PhotoId, metadata: &SmartPreviewMetadata) -> StoredEdit {
    let (saved, lock) = match load_edit(id) {
        Ok(edit) => (
            edit.recipe,
            edit.read_only.then_some(EditLock::NewerVersion),
        ),
        Err(_) => (None, Some(EditLock::Unreadable)),
    };
    StoredEdit {
        recipe: saved.unwrap_or_else(|| unedited_recipe(metadata.starting_chroma)),
        lock,
    }
}

#[cfg(test)]
mod tests {
    use rohditor_sidecar::marks::{ColorLabel, MarksChange, PhotoMarks};
    use rohditor_sidecar::{create_copy, save_recipe, sidecar_path, update_marks};

    use super::*;
    use crate::api::PhotoLabel;
    use crate::test_support::{write_smart_preview, write_unedited_smart_preview};

    #[test]
    fn a_folder_lists_photos_and_copies_with_their_marks() {
        let folder = tempfile::tempdir().expect("scratch folder");
        let photo = PhotoId::original(folder.path().join("b.ARW"));
        write_smart_preview(&photo);
        update_marks(&photo, |_| PhotoMarks {
            rating: 4,
            label: Some(ColorLabel::Green),
            ..PhotoMarks::default()
        })
        .expect("mark");
        let copy = create_copy(&photo).expect("copy");
        update_marks(&copy, |marks| marks.with(MarksChange::Rating(1))).expect("rate the copy");
        let without = PhotoId::original(folder.path().join("a.ARW"));
        save_recipe(&without, &EditRecipe::default()).expect("save");
        for other in [
            "notes.txt",
            ".c.ARW.rohsmart.1.0.tmp",
            ".d.ARW.rohsmart",
            "b.ARW.conflict-phone.rohdit",
            "b.ARW.copy-2.conflict-phone.rohdit",
            "b.ARW.rohdit.unreadable",
        ] {
            fs::write(folder.path().join(other), "x").expect("write");
        }

        let photos = list(folder.path()).expect("list");
        let seen: Vec<_> = photos
            .iter()
            .map(|photo| (photo.name.as_str(), photo.rating, photo.label))
            .collect();
        assert_eq!(
            seen,
            [
                ("a.ARW", 0, None),
                ("b.ARW", 4, Some(PhotoLabel::Green)),
                ("b.ARW, Copy 2", 1, Some(PhotoLabel::Green)),
            ]
        );
        assert_eq!(photos[0].smart_preview, SmartPreviewStatus::Missing);
        assert!(list(&folder.path().join("absent")).is_err());
    }

    #[test]
    fn a_smart_preview_is_out_of_date_once_a_setting_before_it_changes() {
        let folder = tempfile::tempdir().expect("scratch folder");
        let id = PhotoId::original(folder.path().join("a.ARW"));
        write_smart_preview(&id);
        assert_eq!(smart_preview_status(&id), SmartPreviewStatus::Current);

        let mut recipe = EditRecipe::default();
        recipe.light.exposure_ev = 1.0;
        save_recipe(&id, &recipe).expect("save");
        assert_eq!(smart_preview_status(&id), SmartPreviewStatus::Current);
        recipe.noise_reduction.luminance = 0.5;
        save_recipe(&id, &recipe).expect("save");
        assert_eq!(smart_preview_status(&id), SmartPreviewStatus::OutOfDate);

        let path = smart_preview_path(id.path()).expect("path");
        fs::write(path, "not a smart preview").expect("damage");
        assert_eq!(smart_preview_status(&id), SmartPreviewStatus::Unreadable);
    }

    #[test]
    fn an_unreadable_sidecar_shows_the_photo_unedited() {
        let folder = tempfile::tempdir().expect("scratch folder");
        let id = PhotoId::original(folder.path().join("a.ARW"));
        write_unedited_smart_preview(&id, Some(0.25));
        let path = smart_preview_path(id.path()).expect("path");
        let metadata = read_smart_preview_metadata(&path).expect("metadata");
        fs::write(sidecar_path(&id).expect("path"), "not json").expect("write");
        let shown = StoredEdit {
            recipe: unedited_recipe(Some(0.25)),
            lock: Some(EditLock::Unreadable),
        };
        assert_eq!(stored_edit(&id, &metadata), shown);
        assert_eq!(list(folder.path()).expect("list")[0].rating, 0);
    }
}
