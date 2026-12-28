//! What the library shows of a photo.
//!
//! The folder of the photos looks like the one on the desktop without its RAW files, so a photo is known by the
//! name of a RAW file that is not there.

use rohditor_core::{smart_preview_aspect_ratio, unedited_recipe, upstream_hash};
use rohditor_edit::EditRecipe;
use rohditor_sidecar::{PhotoId, list_conflict_copies, load_edit};
use rohditor_smartpreview::{
    FORMAT_VERSION, SmartPreviewError, SmartPreviewMetadata, read_smart_preview_metadata,
    smart_preview_path,
};

use crate::api::{EditLock, Photo, SmartPreviewStatus};

pub(crate) fn photo_id(raw_file: String, copy: Option<u32>) -> PhotoId {
    PhotoId::from_copy(raw_file, copy)
}

/// One photo or virtual copy as it is now.
pub(crate) fn read(id: &PhotoId) -> Photo {
    // As if there were none, when the folder cannot be read.
    let others = list_conflict_copies(id).unwrap_or_default().len();
    describe(id, u32::try_from(others).unwrap_or(u32::MAX))
}

pub(crate) fn describe(id: &PhotoId, other_versions: u32) -> Photo {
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
        kept_thumbnail: None,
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
    use std::fs;

    use rohditor_sidecar::{save_recipe, sidecar_path};

    use super::*;
    use crate::test_support::{write_smart_preview, write_unedited_smart_preview};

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
