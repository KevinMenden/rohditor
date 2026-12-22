//! Editing the **Photo metadata** of one or more photos: their sidecars hold it.

use std::path::PathBuf;

use rohditor_catalog::PhotoId;
use rohditor_catalog::photo_metadata::{MetadataChange, SharedMetadata};
use rohditor_catalog::xmp::XmpUpdate;

use crate::persistence::{self, PersistenceError};
use crate::xmp_sidecar::write_xmp_sidecar;

/// What the metadata of `photos` has in common. Fails if one of them cannot be read, since a
/// form would show its texts as missing.
pub fn load_shared_metadata(photos: &[PathBuf]) -> Result<SharedMetadata, PersistenceError> {
    let metadata: Vec<_> = photos
        .iter()
        .map(|photo| persistence::load_photo_metadata(&PhotoId::original(photo)))
        .collect::<Result<_, _>>()?;
    Ok(SharedMetadata::of(&metadata))
}

/// Write `change` to the sidecars of `photos`. With `write_xmp` (the user's setting), changed
/// keywords also go to the XMP sidecar beside each photo. Every photo is tried; the errors of
/// those that failed are returned.
pub fn describe_photos(
    photos: &[PathBuf],
    change: &MetadataChange,
    write_xmp: bool,
) -> Vec<PersistenceError> {
    let describe = |photo: &PathBuf| {
        let id = PhotoId::original(photo);
        let metadata = persistence::update_photo_metadata(&id, |old| change.apply(old))?;
        if write_xmp && change.changes_keywords() {
            let update = XmpUpdate {
                marks: persistence::load_marks(&id)?,
                keywords: Some(metadata.keywords.as_deref().unwrap_or_default()),
            };
            write_xmp_sidecar(photo, &update)?;
        }
        Ok(())
    };
    photos
        .iter()
        .filter_map(|photo| describe(photo).err())
        .collect()
}

#[cfg(test)]
mod tests {
    use rohditor_catalog::marks::MarksChange;
    use rohditor_catalog::xmp;

    use super::*;
    use crate::catalog::test_directory::TestDirectory;

    fn names(keywords: &[&str]) -> Vec<String> {
        keywords.iter().map(|&keyword| keyword.to_owned()).collect()
    }

    fn add(keywords: &[&str]) -> MetadataChange {
        MetadataChange {
            added_keywords: names(keywords),
            ..MetadataChange::default()
        }
    }

    #[test]
    fn several_photos_are_described_and_the_failures_reported() {
        let directory = TestDirectory::new();
        let [a, b, broken] = ["a.arw", "b.arw", "broken.arw"].map(|n| directory.create_arw(n));
        let sidecar = persistence::sidecar_path(&PhotoId::original(&broken)).expect("sidecar path");
        std::fs::write(sidecar, b"not json").expect("break the sidecar");
        assert!(describe_photos(std::slice::from_ref(&a), &add(&["heron"]), false).is_empty());

        let change = MetadataChange {
            creator: Some("Zoë".to_owned()),
            ..add(&["sea"])
        };
        let photos = [a.clone(), broken, b.clone()];
        let errors = describe_photos(&photos, &change, false);
        assert!(matches!(errors[..], [PersistenceError::Parse { .. }]));
        assert!(load_shared_metadata(&photos).is_err());

        let shared = load_shared_metadata(&[a.clone(), b]).expect("load");
        assert_eq!(shared.creator.as_deref(), Some("Zoë"));
        assert_eq!(shared.keywords, names(&["sea"]));
        assert_eq!(shared.other_keywords, names(&["heron"]));
        assert!(xmp::existing_paths(&a).is_empty(), "not asked for");
    }

    #[test]
    fn changed_keywords_go_to_the_xmp_sidecar_with_the_marks_kept() {
        let directory = TestDirectory::new();
        let photo = directory.create_arw("a.arw");
        let photos = std::slice::from_ref(&photo);
        persistence::update_marks(&PhotoId::original(&photo), |marks| {
            marks.with(MarksChange::Rating(4))
        })
        .expect("rate");

        // The XMP file holds no other field, so none is written for one.
        let title = MetadataChange {
            title: Some("Dawn".to_owned()),
            ..MetadataChange::default()
        };
        assert!(describe_photos(photos, &title, true).is_empty());
        assert!(xmp::existing_paths(&photo).is_empty());

        assert!(describe_photos(photos, &add(&["heron", "sea"]), true).is_empty());
        let (_, written) = xmp::read_beside(&photo).expect("an XMP sidecar");
        assert_eq!(written.keywords, names(&["heron", "sea"]));
        assert_eq!(written.marks.rating, 4);

        let remove = MetadataChange {
            removed_keywords: names(&["heron", "sea"]),
            ..MetadataChange::default()
        };
        assert!(describe_photos(photos, &remove, true).is_empty());
        let (_, written) = xmp::read_beside(&photo).expect("an XMP sidecar");
        assert!(written.keywords.is_empty());
        assert_eq!(written.marks.rating, 4);
    }
}
