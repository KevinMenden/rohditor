//! The title, caption, keywords, creator and copyright a sidecar holds.

use std::path::Path;

use rohditor_catalog::photo_metadata::PhotoMetadata;
use rohditor_catalog::xmp;

use super::{
    LibraryData, PersistenceError, SidecarParts, lock_sidecars, read_library_data, read_parts,
    sidecar_path, write_or_remove,
};

/// What the user wrote about a source: the metadata of its sidecar, with the keywords of the
/// XMP sidecar beside it until keywords are set here.
pub fn load_photo_metadata(source: &Path) -> Result<PhotoMetadata, PersistenceError> {
    let stored = read_library_data(&sidecar_path(source)?)?.metadata;
    Ok(with_xmp_keywords(source, stored))
}

/// Change the metadata of a source and return the new one, normalized. The rest of the sidecar
/// is kept. A sidecar left with nothing is removed.
pub fn update_photo_metadata(
    source: &Path,
    change: impl FnOnce(PhotoMetadata) -> PhotoMetadata,
) -> Result<PhotoMetadata, PersistenceError> {
    let path = sidecar_path(source)?;
    let _writing = lock_sidecars();
    let parts = read_parts(&path)?;
    let stored = parts.library;
    let shown = with_xmp_keywords(source, stored.metadata.clone());
    let changed = change(shown.clone()).normalized();
    let mut metadata = changed.clone();
    if changed.keywords == shown.keywords {
        // Another field changed: the XMP file's keywords are still not ours.
        metadata.keywords = stored.metadata.keywords;
    } else if shown.keywords.is_none() && changed.keywords.as_ref().is_some_and(Vec::is_empty) {
        // There were none to take away.
        metadata.keywords = None;
    }
    let library = LibraryData { metadata, ..stored };
    write_or_remove(&path, SidecarParts { library, ..parts })?;
    Ok(changed)
}

/// `stored` with the keywords of the XMP sidecar beside `source` if it has none of its own.
fn with_xmp_keywords(source: &Path, stored: PhotoMetadata) -> PhotoMetadata {
    if stored.keywords.is_some() {
        return stored;
    }
    let found = xmp::read_beside(source).map(|(_, found)| found.keywords);
    PhotoMetadata {
        keywords: found.filter(|keywords| !keywords.is_empty()),
        ..stored
    }
}

#[cfg(test)]
mod tests {
    use std::fs;

    use rohditor_catalog::marks::MarksChange;
    use rohditor_edit::EditRecipe;

    use super::super::{load_marks, load_recipe, save_recipe, update_marks};
    use super::*;

    const XMP: &str = r#"<x:xmpmeta xmlns:x="adobe:ns:meta/"><rdf:RDF xmlns:rdf="http://www.w3.org/1999/02/22-rdf-syntax-ns#">
        <rdf:Description xmlns:dc="http://purl.org/dc/elements/1.1/">
          <dc:subject><rdf:Bag><rdf:li>heron</rdf:li><rdf:li>sea</rdf:li></rdf:Bag></dc:subject>
        </rdf:Description></rdf:RDF></x:xmpmeta>"#;

    fn keywords(names: &[&str]) -> Option<Vec<String>> {
        Some(names.iter().map(|&name| name.to_owned()).collect())
    }

    #[test]
    fn metadata_the_marks_and_the_recipe_keep_each_other() {
        let directory = tempfile::tempdir().expect("scratch folder");
        let source = directory.path().join("photo.ARW");
        let written = update_photo_metadata(&source, |_| PhotoMetadata {
            title: " Dawn ".to_owned(),
            caption: "Zoë's heron.\nLow tide.".to_owned(),
            keywords: keywords(&["heron", "Heron", "sea"]),
            creator: "Zoë".to_owned(),
            copyright: "© Zoë".to_owned(),
        })
        .expect("describe");
        assert_eq!(written.title, "Dawn");
        assert_eq!(written.keywords, keywords(&["heron", "sea"]));

        let mut recipe = EditRecipe::default();
        recipe.light.exposure_ev = 0.75;
        save_recipe(&source, &recipe).expect("save recipe");
        update_marks(&source, |marks| marks.with(MarksChange::Rating(4))).expect("rate");
        assert_eq!(load_photo_metadata(&source).expect("load"), written);

        update_photo_metadata(&source, |metadata| PhotoMetadata {
            title: String::new(),
            ..metadata
        })
        .expect("clear the title");
        let left = load_photo_metadata(&source).expect("load");
        assert_eq!((left.title.as_str(), left.creator.as_str()), ("", "Zoë"));
        assert_eq!(load_recipe(&source).expect("load recipe"), Some(recipe));
        assert_eq!(load_marks(&source).expect("load marks").rating, 4);
    }

    #[test]
    fn a_sidecar_left_with_nothing_is_removed() {
        let directory = tempfile::tempdir().expect("scratch folder");
        let source = directory.path().join("photo.ARW");
        let path = sidecar_path(&source).expect("sidecar path");
        let set = |names: &[&str]| {
            update_photo_metadata(&source, |metadata| PhotoMetadata {
                keywords: keywords(names),
                ..metadata
            })
            .expect("set keywords");
        };
        set(&[]);
        assert!(!path.exists(), "there were none to take away");
        set(&["heron"]);
        // The metadata alone keeps the sidecar when the marks are cleared.
        update_marks(&source, |marks| marks.with(MarksChange::Rating(0))).expect("unrate");
        assert!(path.exists());
        update_photo_metadata(&source, |_| PhotoMetadata::default()).expect("clear");
        assert!(!path.exists());
    }

    #[test]
    fn the_xmp_sidecars_keywords_show_until_they_are_changed_here() {
        let directory = tempfile::tempdir().expect("scratch folder");
        let source = directory.path().join("photo.ARW");
        fs::write(directory.path().join("photo.xmp"), XMP).expect("write xmp");
        let shown = || load_photo_metadata(&source).expect("load").keywords;
        assert_eq!(shown(), keywords(&["heron", "sea"]));

        // Another field leaves them the XMP file's, so they still follow it.
        update_photo_metadata(&source, |metadata| PhotoMetadata {
            title: "Dawn".to_owned(),
            ..metadata
        })
        .expect("set the title");
        fs::write(
            directory.path().join("photo.xmp"),
            XMP.replace("heron", "egret"),
        )
        .expect("rewrite xmp");
        assert_eq!(shown(), keywords(&["egret", "sea"]));

        update_photo_metadata(&source, |metadata| PhotoMetadata {
            keywords: keywords(&[]),
            ..metadata
        })
        .expect("clear the keywords");
        assert_eq!(shown(), keywords(&[]), "the XMP file's do not come back");
    }

    #[test]
    fn an_unreadable_sidecar_is_reported_and_never_replaced() {
        let directory = tempfile::tempdir().expect("scratch folder");
        let source = directory.path().join("photo.ARW");
        let path = sidecar_path(&source).expect("sidecar path");
        fs::write(&path, b"not json").expect("write malformed sidecar");
        assert!(load_photo_metadata(&source).is_err());
        assert!(update_photo_metadata(&source, |metadata| metadata).is_err());
        assert_eq!(fs::read(&path).expect("still there"), b"not json");
    }
}
