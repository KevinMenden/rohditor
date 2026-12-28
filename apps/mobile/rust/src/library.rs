//! The photos of a folder of smart previews and sidecars.
//!
//! The folder looks like the one on the desktop without its RAW files, so a photo is known by the
//! name of a RAW file that is not there.

use std::collections::{BTreeMap, BTreeSet};
use std::ffi::OsStr;
use std::fs;
use std::io;
use std::path::Path;

use rohditor_core::{smart_preview_aspect_ratio, unedited_recipe, upstream_hash};
use rohditor_edit::EditRecipe;
use rohditor_sidecar::marks::PickFlag;
use rohditor_sidecar::{
    PhotoId, SIDECAR_SUFFIX, list_conflict_copies, load_edit, load_marks, parse_conflict_copy_name,
    parse_copy_sidecar_name,
};
use rohditor_smartpreview::{
    FORMAT_VERSION, SMART_PREVIEW_SUFFIX, SmartPreviewError, SmartPreviewMetadata,
    read_smart_preview_metadata, smart_preview_path,
};

use crate::api::{EditLock, Photo, SmartPreviewStatus};

pub(crate) fn photo_id(raw_file: String, copy: Option<u32>) -> PhotoId {
    PhotoId::from_copy(raw_file, copy)
}

/// Every photo and virtual copy of `folder` with a smart preview or a sidecar, copies after their
/// photo. Those that were rejected on the desktop, which writes no smart previews for them, are left
/// out, and so are those in its subfolders. `in_cloud` has the paths in `folder` of the smart
/// previews that are only in the cloud.
pub(crate) fn list(folder: &Path, in_cloud: &[String]) -> io::Result<Vec<Photo>> {
    let in_cloud: BTreeSet<_> = (in_cloud.iter())
        .filter(|path| !path.contains('/'))
        .filter_map(|name| raw_name(OsStr::new(name)))
        .collect();
    let mut found: BTreeSet<_> = in_cloud.iter().map(|name| (name.clone(), None)).collect();
    // By the name of the sidecar.
    let mut conflict_copies = BTreeMap::<String, u32>::new();
    for entry in fs::read_dir(folder)? {
        let name = entry?.file_name();
        // A copy has only a sidecar of its own; its photo comes from other files.
        if let Some((raw_name, copy)) = parse_copy_sidecar_name(&name) {
            found.insert((raw_name, Some(copy)));
        } else if let Some(raw_name) = raw_name(&name) {
            found.insert((raw_name, None));
        } else if let Some(sidecar) = name.to_str().and_then(parse_conflict_copy_name) {
            *conflict_copies.entry(sidecar).or_default() += 1;
        }
    }
    Ok(found
        .into_iter()
        .map(|(raw_name, copy)| (PhotoId::from_copy(folder.join(&raw_name), copy), raw_name))
        .filter(|(id, _)| !is_rejected(id))
        .map(|(id, raw_name)| {
            let sidecar = id.sidecar_path();
            let sidecar = sidecar.as_ref().and_then(|path| path.file_name()?.to_str());
            let others = sidecar.and_then(|name| conflict_copies.get(name));
            let mut photo = describe(&id, others.copied().unwrap_or(0));
            if photo.smart_preview == SmartPreviewStatus::Missing && in_cloud.contains(&raw_name) {
                photo.smart_preview = SmartPreviewStatus::InCloud;
            }
            photo
        })
        .collect())
}

/// Whether the photo or virtual copy itself is rejected. Not if its sidecar cannot be read.
fn is_rejected(id: &PhotoId) -> bool {
    load_marks(id).is_ok_and(|marks| marks.flag == PickFlag::Rejected)
}

/// One photo or virtual copy as it is now.
pub(crate) fn read(id: &PhotoId) -> Photo {
    // As if there were none, when the folder cannot be read.
    let others = list_conflict_copies(id).unwrap_or_default().len();
    describe(id, u32::try_from(others).unwrap_or(u32::MAX))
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

fn describe(id: &PhotoId, other_versions: u32) -> Photo {
    let (smart_preview, aspect_ratio) = smart_preview_status(id);
    let file_name = id.path().file_name().unwrap_or_default().to_string_lossy();
    Photo {
        raw_file: id.path().to_string_lossy().into_owned(),
        copy: id.copy(),
        name: match id.copy_label() {
            Some(copy) => format!("{file_name}, {copy}"),
            None => file_name.into_owned(),
        },
        aspect_ratio,
        smart_preview,
        other_versions,
    }
}

/// Whether the photo can be shown, and if so its width by height.
fn smart_preview_status(id: &PhotoId) -> (SmartPreviewStatus, Option<f64>) {
    let Some(path) = smart_preview_path(id.path()).filter(|path| path.exists()) else {
        return (SmartPreviewStatus::Missing, None);
    };
    let metadata = match read_smart_preview_metadata(&path) {
        Ok(metadata) => metadata,
        Err(SmartPreviewError::UnsupportedVersion { found }) if found < FORMAT_VERSION => {
            return (SmartPreviewStatus::TooOld, None);
        }
        Err(SmartPreviewError::UnsupportedVersion { .. }) => {
            return (SmartPreviewStatus::TooNew, None);
        }
        Err(_) => return (SmartPreviewStatus::Unreadable, None),
    };
    let recipe = stored_edit(id, &metadata).recipe;
    let status = if upstream_hash(&recipe, &metadata.demosaic) == metadata.upstream_hash {
        SmartPreviewStatus::Current
    } else {
        SmartPreviewStatus::OutOfDate
    };
    (status, smart_preview_aspect_ratio(&metadata, &recipe).ok())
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
    use rohditor_edit::NormalizedCropRect;
    use rohditor_sidecar::marks::PhotoMarks;
    use rohditor_sidecar::{create_copy, save_recipe, sidecar_path, update_marks};

    use super::*;
    use crate::test_support::{HEIGHT, WIDTH, write_smart_preview, write_unedited_smart_preview};

    #[test]
    fn a_folder_lists_photos_and_copies_with_their_shape() {
        let folder = tempfile::tempdir().expect("scratch folder");
        let photo = PhotoId::original(folder.path().join("b.ARW"));
        write_smart_preview(&photo);
        save_recipe(&photo, &EditRecipe::default()).expect("save");
        let copy = create_copy(&photo).expect("copy");
        let mut cropped = EditRecipe::default();
        cropped.geometry.crop = Some(NormalizedCropRect {
            left: 0.0,
            top: 0.0,
            right: 1.0,
            bottom: 0.5,
        });
        save_recipe(&copy, &cropped).expect("crop the copy");
        let without = PhotoId::original(folder.path().join("a.ARW"));
        save_recipe(&without, &EditRecipe::default()).expect("save");
        for other in [
            "notes.txt",
            ".c.ARW.rohsmart.1.0.tmp",
            ".d.ARW.rohsmart",
            "b.ARW.conflict-phone.rohdit",
            "b.ARW.copy-2.conflict-phone.rohdit",
            "b.ARW-laptop-safeBackup-0001.rohdit",
            "b.ARW.copy-2 (conflicted copy 2026-12-28 093612).rohdit",
            "b.ARW.copy-2-laptop-3.rohdit",
            "b.ARW.rohdit.unreadable",
        ] {
            fs::write(folder.path().join(other), "x").expect("write");
        }

        fs::create_dir(folder.path().join("2026")).expect("a subfolder");
        fs::write(folder.path().join("2026/e.ARW.rohsmart"), "x").expect("write");

        let in_cloud = [
            "a.ARW.rohsmart",
            "b.ARW.rohsmart",
            "z.ARW.rohsmart",
            "2026/f.ARW.rohsmart",
        ];
        let photos = list(folder.path(), &in_cloud.map(str::to_owned)).expect("list");
        let seen: Vec<_> = photos
            .iter()
            .map(|photo| (photo.name.as_str(), photo.aspect_ratio))
            .collect();
        // The test photo is turned by 90 degrees.
        let aspect = HEIGHT as f64 / WIDTH as f64;
        assert_eq!(
            seen,
            [
                ("a.ARW", None),
                ("b.ARW", Some(aspect)),
                ("b.ARW, Copy 2", Some(aspect * 2.0)),
                ("z.ARW", None),
            ]
        );
        let statuses: Vec<_> = photos.iter().map(|photo| photo.smart_preview).collect();
        assert_eq!(statuses[0], SmartPreviewStatus::InCloud);
        assert_ne!(statuses[1], SmartPreviewStatus::InCloud, "it is here too");
        assert_eq!(statuses[3], SmartPreviewStatus::InCloud);
        let others: Vec<_> = photos.iter().map(|photo| photo.other_versions).collect();
        assert_eq!(others, [0, 2, 3, 0]);
        assert_eq!(read(&copy).other_versions, 3);
        assert_eq!(
            list(folder.path(), &[]).expect("list")[0].smart_preview,
            SmartPreviewStatus::Missing
        );
        assert!(list(&folder.path().join("absent"), &[]).is_err());
    }

    #[test]
    fn rejected_photos_and_copies_are_left_out() {
        let folder = tempfile::tempdir().expect("scratch folder");
        let photo = |name: &str| PhotoId::original(folder.path().join(name));
        let mark = |id: &PhotoId, flag| {
            update_marks(id, |marks| PhotoMarks { flag, ..marks }).expect("mark");
        };
        // Without a smart preview, as the desktop leaves them.
        mark(&photo("a.ARW"), PickFlag::Rejected);
        mark(&photo("b.ARW"), PickFlag::Picked);
        write_smart_preview(&photo("c.ARW"));
        mark(&photo("c.ARW"), PickFlag::Rejected);
        let copy = create_copy(&photo("c.ARW")).expect("copy");
        mark(&copy, PickFlag::Unflagged);
        write_smart_preview(&photo("d.ARW"));
        let rejected_copy = create_copy(&photo("d.ARW")).expect("copy");
        mark(&rejected_copy, PickFlag::Rejected);
        fs::write(folder.path().join("e.ARW.rohdit"), "not json").expect("write");

        let names = |in_cloud: &[String]| -> Vec<_> {
            let photos = list(folder.path(), in_cloud).expect("list");
            photos.into_iter().map(|photo| photo.name).collect()
        };
        let shown = ["b.ARW", "c.ARW, Copy 2", "d.ARW", "e.ARW"];
        assert_eq!(names(&["a.ARW.rohsmart".to_owned()]), shown);
        mark(&photo("a.ARW"), PickFlag::Unflagged);
        // Without a flag it has no sidecar any more, only its smart preview in the cloud.
        assert_eq!(names(&["a.ARW.rohsmart".to_owned()])[0], "a.ARW");
    }

    #[test]
    fn the_status_says_why_a_smart_preview_is_not_current() {
        let folder = tempfile::tempdir().expect("scratch folder");
        let id = PhotoId::original(folder.path().join("a.ARW"));
        write_smart_preview(&id);
        assert_eq!(smart_preview_status(&id).0, SmartPreviewStatus::Current);

        let mut recipe = EditRecipe::default();
        recipe.light.exposure_ev = 1.0;
        save_recipe(&id, &recipe).expect("save");
        assert_eq!(smart_preview_status(&id).0, SmartPreviewStatus::Current);
        recipe.noise_reduction.luminance = 0.5;
        save_recipe(&id, &recipe).expect("save");
        assert_eq!(smart_preview_status(&id).0, SmartPreviewStatus::OutOfDate);

        let path = smart_preview_path(id.path()).expect("path");
        // The version comes after the eight bytes that mark the format.
        let mut bytes = fs::read(&path).expect("read");
        for (version, status) in [
            (FORMAT_VERSION - 1, SmartPreviewStatus::TooOld),
            (FORMAT_VERSION + 1, SmartPreviewStatus::TooNew),
        ] {
            bytes[8..12].copy_from_slice(&version.to_le_bytes());
            fs::write(&path, &bytes).expect("write");
            assert_eq!(smart_preview_status(&id).0, status);
        }
        fs::write(path, "not a smart preview").expect("damage");
        assert_eq!(smart_preview_status(&id).0, SmartPreviewStatus::Unreadable);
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
    }
}
