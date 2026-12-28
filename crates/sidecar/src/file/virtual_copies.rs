//! Create, list, and delete **Virtual copies** of a photo.
//!
//! Each copy has its own `.copy-<n>.rohdit` sidecar beside the RAW file. The
//! copy sidecars are the source of truth: a copy exists while its file does.

use std::io;
use std::path::Path;

use crate::{PhotoId, list_copy_numbers, next_copy_number, storage};

use super::conflicts::{list_conflict_copies, remove};
use super::photo_metadata::with_xmp_keywords;
use super::{
    LibraryData, SidecarError, SidecarParts, effective_marks, lock_sidecars, read_parts,
    sidecar_path,
};

/// List every **Virtual copy** of `source` that has a sidecar on disk, in
/// ascending copy-number order.
#[must_use]
pub fn list_copies(source: &Path) -> Vec<PhotoId> {
    list_copy_numbers(source)
        .into_iter()
        .map(|copy| PhotoId::virtual_copy(source, copy))
        .collect()
}

/// Create a new **Virtual copy** of `source`, starting from its current recipe,
/// marks, and metadata. Snapshots are not copied.
///
/// The new copy's `.copy-<n>.rohdit` file is always written (even when empty),
/// because the sidecar file's existence is what defines the copy.
/// Virtual copies never read or write XMP sidecars.
pub fn create_copy(source: &PhotoId) -> Result<PhotoId, SidecarError> {
    let source_path = sidecar_path(source)?;
    let _writing = lock_sidecars();
    let parts = read_parts(&source_path)?;
    // Take the marks and keywords the user currently sees (which may come from
    // an XMP sidecar for the original photo), but mark nothing as XMP-imported:
    // virtual copies never read or write XMP sidecars.
    let shown_marks = effective_marks(source, &parts.library).marks;
    let shown_metadata = with_xmp_keywords(source, parts.library.metadata);
    let copy_parts = SidecarParts {
        recipe: parts.recipe,
        library: LibraryData {
            marks: shown_marks,
            xmp_imported: false,
            metadata: shown_metadata,
        },
        snapshots: Vec::new(),
    };

    let existing = list_copy_numbers(source.path());
    let mut next = next_copy_number(&existing);
    loop {
        let copy_id = PhotoId::virtual_copy(source.path(), next);
        let path = sidecar_path(&copy_id)?;
        match write_new_project(&path, copy_parts.clone()) {
            Ok(()) => return Ok(copy_id),
            // Another process created this copy number between listing and open.
            Err(SidecarError::Write { source, .. })
                if source.kind() == io::ErrorKind::AlreadyExists =>
            {
                next = next.saturating_add(1);
            }
            Err(error) => return Err(error),
        }
    }
}

/// Delete a **Virtual copy** by removing its sidecar file and its **Conflict copies**, which a new
/// virtual copy with the same number would otherwise take for its own.
///
/// Refuses to delete an original photo (`id.is_original()`). Never touches the
/// RAW file or the original photo's sidecar.
pub fn delete_copy(id: &PhotoId) -> Result<(), SidecarError> {
    if id.is_original() {
        return Err(SidecarError::NotAVirtualCopy { id: id.clone() });
    }
    let path = sidecar_path(id)?;
    let _writing = lock_sidecars();
    for version in list_conflict_copies(id)? {
        remove(&version)?;
    }
    remove(&path)
}

fn write_new_project(path: &Path, parts: SidecarParts) -> Result<(), SidecarError> {
    let bytes = parts.into_json(path)?;
    storage::write_new(path, &bytes).map_err(|source| SidecarError::Write {
        path: path.to_owned(),
        source,
    })
}

#[cfg(test)]
mod tests {
    use std::fs;

    use crate::conflict_copy_path;
    use crate::marks::{ColorLabel, MarksChange, PickFlag};
    use crate::photo_metadata::PhotoMetadata;
    use rohditor_edit::EditRecipe;

    use super::super::{
        load_marks, load_photo_metadata, load_recipe, save_recipe, update_marks,
        update_photo_metadata,
    };
    use super::*;

    const XMP: &str = r#"<x:xmpmeta xmlns:x="adobe:ns:meta/"><rdf:RDF xmlns:rdf="http://www.w3.org/1999/02/22-rdf-syntax-ns#">
        <rdf:Description xmlns:xmp="http://ns.adobe.com/xap/1.0/" xmlns:dc="http://purl.org/dc/elements/1.1/"
          xmp:Rating="4" xmp:Label="Green"><dc:subject><rdf:Bag><rdf:li>heron</rdf:li></rdf:Bag></dc:subject>
        </rdf:Description></rdf:RDF></x:xmpmeta>"#;

    #[test]
    fn copy_starts_from_photo_then_diverges_independently() {
        let dir = tempfile::tempdir().expect("temp dir");
        let raw = dir.path().join("photo.ARW");
        fs::write(&raw, b"raw-bytes").expect("write raw");
        let original = PhotoId::original(&raw);

        let mut recipe = EditRecipe::default();
        recipe.light.exposure_ev = 0.5;
        save_recipe(&original, &recipe).expect("save recipe");
        update_marks(&original, |marks| marks.with(MarksChange::Rating(3))).expect("rate");
        update_photo_metadata(&original, |_| PhotoMetadata {
            title: "Original".to_owned(),
            keywords: Some(vec!["bird".to_owned()]),
            ..PhotoMetadata::default()
        })
        .expect("describe");

        let copy = create_copy(&original).expect("create copy");
        assert_eq!(copy.copy(), Some(2));
        assert_eq!(list_copies(&raw), vec![copy.clone()]);

        // Copy inherits recipe, marks, and metadata.
        assert_eq!(
            load_recipe(&copy).expect("load copy recipe"),
            Some(recipe.clone())
        );
        assert_eq!(load_marks(&copy).expect("load copy marks").rating, 3);
        assert_eq!(
            load_photo_metadata(&copy)
                .expect("load copy metadata")
                .title,
            "Original"
        );

        // Edit copy independently.
        let mut copy_recipe = recipe.clone();
        copy_recipe.light.exposure_ev = -1.25;
        save_recipe(&copy, &copy_recipe).expect("save copy recipe");
        update_marks(&copy, |marks| {
            marks
                .with(MarksChange::Rating(5))
                .with(MarksChange::Label(Some(ColorLabel::Red)))
                .with(MarksChange::Flag(PickFlag::Picked))
        })
        .expect("rate copy");
        update_photo_metadata(&copy, |metadata| PhotoMetadata {
            title: "Copy 2".to_owned(),
            keywords: Some(vec!["portrait".to_owned()]),
            ..metadata
        })
        .expect("describe copy");

        // Original is unchanged.
        assert_eq!(
            load_recipe(&original).expect("load orig recipe"),
            Some(recipe)
        );
        assert_eq!(load_marks(&original).expect("load orig marks").rating, 3);
        assert_eq!(
            load_photo_metadata(&original)
                .expect("load orig metadata")
                .title,
            "Original"
        );

        // Delete copy: RAW and original sidecar are byte-identical.
        let raw_before = fs::read(&raw).expect("read raw");
        let orig_sidecar = sidecar_path(&original).expect("orig sidecar");
        let orig_before = fs::read(&orig_sidecar).expect("read orig sidecar");
        let copy_sidecar = sidecar_path(&copy).expect("copy sidecar");
        assert!(copy_sidecar.exists());

        delete_copy(&copy).expect("delete copy");
        assert!(!copy_sidecar.exists());
        assert!(list_copies(&raw).is_empty());
        assert_eq!(fs::read(&raw).expect("read raw after"), raw_before);
        assert_eq!(
            fs::read(&orig_sidecar).expect("read orig sidecar after"),
            orig_before
        );
    }

    #[test]
    fn clearing_copy_keeps_its_sidecar_file() {
        let dir = tempfile::tempdir().expect("temp dir");
        let raw = dir.path().join("empty.ARW");
        let original = PhotoId::original(&raw);

        let copy = create_copy(&original).expect("create empty copy");
        let copy_sidecar = sidecar_path(&copy).expect("copy sidecar");
        assert!(copy_sidecar.exists());

        update_marks(&copy, |marks| marks.with(MarksChange::Rating(0))).expect("clear marks");
        update_photo_metadata(&copy, |_| PhotoMetadata::default()).expect("clear metadata");
        assert!(
            copy_sidecar.exists(),
            "virtual copy sidecar must remain even when empty"
        );
    }

    #[test]
    fn copy_does_not_read_xmp_sidecar_after_creation() {
        let dir = tempfile::tempdir().expect("temp dir");
        let raw = dir.path().join("xmp.ARW");
        let original = PhotoId::original(&raw);
        let copy = create_copy(&original).expect("create copy before xmp");

        // XMP added after copy exists: original sees it, copy does not.
        fs::write(dir.path().join("xmp.xmp"), XMP).expect("write xmp");
        assert_eq!(load_marks(&original).expect("orig marks").rating, 4);
        assert_eq!(
            load_photo_metadata(&original)
                .expect("orig metadata")
                .keywords,
            Some(vec!["heron".to_owned()])
        );
        assert!(load_marks(&copy).expect("copy marks").is_unmarked());
        assert_eq!(
            load_photo_metadata(&copy).expect("copy metadata").keywords,
            None
        );
    }

    #[test]
    fn a_new_copy_does_not_get_the_conflict_copies_of_a_deleted_one() {
        let dir = tempfile::tempdir().expect("temp dir");
        let raw = dir.path().join("a.ARW");
        let original = PhotoId::original(&raw);
        save_recipe(&original, &EditRecipe::default()).expect("save");
        let copy = create_copy(&original).expect("create copy");
        let sidecar = sidecar_path(&copy).expect("copy sidecar");
        let of_copy = conflict_copy_path(&sidecar, "laptop", 1).expect("path");
        fs::copy(&sidecar, &of_copy).expect("conflict copy");
        let of_original = dir.path().join("a.ARW.conflict-laptop.rohdit");
        fs::copy(&sidecar, &of_original).expect("conflict copy");

        delete_copy(&copy).expect("delete copy");
        assert_eq!(create_copy(&original).expect("create copy"), copy);
        assert!(list_conflict_copies(&copy).expect("list").is_empty());
        assert!(of_original.exists());
    }

    #[test]
    fn delete_copy_refuses_original_photo() {
        let dir = tempfile::tempdir().expect("temp dir");
        let raw = dir.path().join("orig.ARW");
        let original = PhotoId::original(&raw);
        update_marks(&original, |marks| marks.with(MarksChange::Rating(4))).expect("rate");
        let sidecar = sidecar_path(&original).expect("sidecar path");

        assert!(matches!(
            delete_copy(&original),
            Err(SidecarError::NotAVirtualCopy { .. })
        ));
        assert!(sidecar.exists());
    }
}
