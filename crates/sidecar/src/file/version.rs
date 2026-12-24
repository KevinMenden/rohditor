//! Sidecars written by a newer Rohditor: they are shown as far as this version understands them,
//! and never changed, because writing one back would drop what it does not understand.

use std::path::Path;

use rohditor_edit::{EDIT_RECIPE_SCHEMA_VERSION, EditRecipe};
use serde::Deserialize;
use serde::de::IgnoredAny;
use serde_json::Value;

use super::{PROJECT_FORMAT_VERSION, SavedEdit, SidecarError};

/// The versions a sidecar was written with. What is not a version number is left as it is: a newer
/// format may have moved the recipe's.
#[derive(Deserialize)]
struct Versions {
    format_version: u64,
    #[serde(default)]
    recipe: Option<RecipeVersion>,
}

#[derive(Deserialize)]
#[serde(untagged)]
enum RecipeVersion {
    Known { schema_version: u64 },
    Unknown(IgnoredAny),
}

/// Whether a newer version wrote the sidecar with these `bytes`: its format or its recipe's schema
/// is one this version does not know. A file that is no sidecar at all is not newer.
pub(super) fn is_newer(bytes: &[u8]) -> bool {
    // An array would be taken for the fields of an object.
    let is_object = bytes.trim_ascii_start().starts_with(b"{");
    is_object
        && serde_json::from_slice::<Versions>(bytes).is_ok_and(|versions| {
            let schema = match versions.recipe {
                Some(RecipeVersion::Known { schema_version }) => schema_version,
                Some(RecipeVersion::Unknown(_)) | None => 0,
            };
            versions.format_version > u64::from(PROJECT_FORMAT_VERSION)
                || schema > u64::from(EDIT_RECIPE_SCHEMA_VERSION)
        })
}

/// Refuse to go on with a sidecar that a newer version wrote.
pub(super) fn refuse_newer(path: &Path, bytes: &[u8]) -> Result<(), SidecarError> {
    if !is_newer(bytes) {
        return Ok(());
    }
    Err(SidecarError::NewerVersion {
        path: path.to_owned(),
    })
}

/// The edit of a sidecar that a newer version wrote, without the settings this version does not
/// know. The recipe is missing if the rest does not make a valid one.
pub(super) fn understood_edit(bytes: &[u8]) -> SavedEdit {
    let mut sidecar: Value = serde_json::from_slice(bytes).unwrap_or_default();
    let mut recipe = sidecar["recipe"].take();
    if let Some(version) = recipe.get_mut("schema_version")
        && version.as_u64() > Some(u64::from(EDIT_RECIPE_SCHEMA_VERSION))
    {
        *version = EDIT_RECIPE_SCHEMA_VERSION.into();
    }
    SavedEdit {
        // Reading a recipe also validates it.
        recipe: serde_json::from_value::<EditRecipe>(recipe).ok(),
        modified: sidecar["modified"].as_u64(),
        read_only: true,
    }
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::path::PathBuf;

    use super::super::{
        add_snapshot, create_copy, load_edit, load_marks, load_photo_metadata, load_recipe,
        load_recipe_file, load_snapshots, save_recipe, sidecar_path, update_marks,
        update_photo_metadata,
    };
    use super::*;
    use crate::PhotoId;
    use crate::marks::MarksChange;
    use crate::photo_metadata::PhotoMetadata;

    /// A photo in `folder` with an edit, three stars, a title and a snapshot, whose sidecar was
    /// then changed by `change`.
    fn photo(folder: &Path, change: impl FnOnce(&mut Value)) -> (PhotoId, PathBuf) {
        let id = PhotoId::original(folder.join("photo.ARW"));
        let mut recipe = EditRecipe::default();
        recipe.light.exposure_ev = 0.75;
        save_recipe(&id, &recipe).expect("save");
        update_marks(&id, |marks| marks.with(MarksChange::Rating(3))).expect("rate");
        update_photo_metadata(&id, |metadata| PhotoMetadata {
            title: "Dawn".to_owned(),
            ..metadata
        })
        .expect("describe");
        add_snapshot(&id, "First", &recipe).expect("snapshot");
        let path = sidecar_path(&id).expect("path");
        let mut sidecar = serde_json::from_slice(&fs::read(&path).expect("read")).expect("JSON");
        change(&mut sidecar);
        fs::write(&path, sidecar.to_string()).expect("write");
        (id, path)
    }

    fn newer_format(sidecar: &mut Value) {
        sidecar["format_version"] = (PROJECT_FORMAT_VERSION + 1).into();
        sidecar["modified"] = 77.into();
        sidecar["location"] = "Lisbon".into();
    }

    fn newer_recipe(sidecar: &mut Value) {
        sidecar["recipe"]["schema_version"] = (EDIT_RECIPE_SCHEMA_VERSION + 1).into();
        sidecar["recipe"]["glow"] = 0.5.into();
    }

    #[test]
    fn a_newer_sidecar_shows_what_is_understood() {
        for change in [newer_format, newer_recipe] {
            let folder = tempfile::tempdir().expect("scratch folder");
            let (id, _) = photo(folder.path(), change);
            let edit = load_edit(&id).expect("load");
            assert!(edit.read_only);
            assert_eq!(edit.recipe.expect("a recipe").light.exposure_ev, 0.75);
            assert_eq!(load_marks(&id).expect("marks").rating, 3);
            assert_eq!(load_photo_metadata(&id).expect("metadata").title, "Dawn");
            assert_eq!(load_snapshots(&id).expect("snapshots").snapshots.len(), 1);
        }
        let folder = tempfile::tempdir().expect("scratch folder");
        let (id, _) = photo(folder.path(), newer_format);
        assert_eq!(load_edit(&id).expect("load").modified, Some(77));
    }

    #[test]
    fn a_newer_recipe_that_makes_no_sense_here_is_left_out() {
        let folder = tempfile::tempdir().expect("scratch folder");
        let (id, _) = photo(folder.path(), |sidecar| {
            newer_recipe(sidecar);
            sidecar["recipe"]["light"]["exposure_ev"] = "auto".into();
        });
        let edit = load_edit(&id).expect("load");
        assert!(edit.read_only);
        assert_eq!(edit.recipe, None);
    }

    #[test]
    fn a_newer_format_is_told_without_a_recipe_version() {
        assert!(is_newer(
            br#" {"format_version": 9999, "recipe": {"glow": 1}}"#
        ));
        assert!(is_newer(
            br#"{"format_version": 9999, "recipe": "a.recipe"}"#
        ));
        assert!(!is_newer(
            br#"{"format_version": 1, "recipe": {"glow": 1}}"#
        ));
        for damaged in ["[9999]", "9999", "", "{\"format_version\": "] {
            assert!(!is_newer(damaged.as_bytes()), "{damaged}");
        }
    }

    #[test]
    fn nothing_changes_a_newer_sidecar() {
        for change in [newer_format, newer_recipe] {
            let folder = tempfile::tempdir().expect("scratch folder");
            let (id, path) = photo(folder.path(), change);
            let before = fs::read(&path).expect("read");
            let recipe = EditRecipe::default();
            let refused = |error| matches!(error, SidecarError::NewerVersion { .. });
            assert!(refused(save_recipe(&id, &recipe).expect_err("save")));
            assert!(refused(update_marks(&id, |marks| marks).expect_err("rate")));
            assert!(refused(
                update_photo_metadata(&id, |metadata| metadata).expect_err("describe")
            ));
            assert!(refused(create_copy(&id).expect_err("copy")));
            assert!(add_snapshot(&id, "Second", &recipe).is_err());
            // Whoever wants the exact edit, to export it say, does not get half of it.
            assert!(refused(load_recipe(&id).expect_err("load")));
            assert!(refused(load_recipe_file(&path).expect_err("load")));
            assert_eq!(fs::read(&path).expect("read"), before);
        }
    }
}
