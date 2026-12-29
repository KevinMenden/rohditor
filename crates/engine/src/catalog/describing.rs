//! Editing the **Photo metadata** of one or more photos: their sidecars hold it.

use rohditor_sidecar::photo_metadata::{MetadataChange, SharedMetadata};
use rohditor_sidecar::xmp::XmpUpdate;
use rohditor_sidecar::{PhotoId, SidecarError};

use rohditor_sidecar::xmp::write_xmp_sidecar;

/// What the metadata of `photos` has in common. Fails if one of them cannot be read, since a
/// form would show its texts as missing.
pub fn load_shared_metadata(photos: &[PhotoId]) -> Result<SharedMetadata, SidecarError> {
    let metadata: Vec<_> = photos
        .iter()
        .map(rohditor_sidecar::load_photo_metadata)
        .collect::<Result<_, _>>()?;
    Ok(SharedMetadata::of(&metadata))
}

/// Write `change` to the sidecars of `photos`. With `write_xmp` (the user's setting), changed
/// keywords also go to the XMP sidecar beside each original photo (virtual copies never write
/// XMP sidecars). Every photo is tried; the errors of those that failed are returned.
pub fn describe_photos(
    photos: &[PhotoId],
    change: &MetadataChange,
    write_xmp: bool,
) -> Vec<SidecarError> {
    let describe = |photo: &PhotoId| {
        let metadata = rohditor_sidecar::update_photo_metadata(photo, |old| change.apply(old))?;
        if write_xmp && photo.is_original() && change.changes_keywords() {
            let update = XmpUpdate {
                marks: rohditor_sidecar::load_marks(photo)?,
                keywords: Some(metadata.keywords.as_deref().unwrap_or_default()),
            };
            write_xmp_sidecar(photo.path(), &update)?;
        }
        Ok(())
    };
    photos
        .iter()
        .filter_map(|photo| describe(photo).err())
        .collect()
}

/// Bring the XMP sidecar of `photo` in line with its keywords, after another version of its sidecar
/// came into use. Nothing happens for a virtual copy, or when this version sets no keywords.
pub fn write_keywords_to_xmp(photo: &PhotoId) -> Result<(), SidecarError> {
    if photo.is_original()
        && let Some(keywords) = rohditor_sidecar::load_photo_metadata(photo)?.keywords
    {
        let update = XmpUpdate {
            marks: rohditor_sidecar::load_marks(photo)?,
            keywords: Some(&keywords),
        };
        write_xmp_sidecar(photo.path(), &update)?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use rohditor_sidecar::marks::MarksChange;
    use rohditor_sidecar::photo_metadata::PhotoMetadata;
    use rohditor_sidecar::xmp;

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
        let [a, b, broken] =
            ["a.arw", "b.arw", "broken.arw"].map(|n| PhotoId::original(directory.create_arw(n)));
        let sidecar = rohditor_sidecar::sidecar_path(&broken).expect("sidecar path");
        std::fs::write(sidecar, b"not json").expect("break the sidecar");
        assert!(describe_photos(std::slice::from_ref(&a), &add(&["heron"]), false).is_empty());

        let change = MetadataChange {
            creator: Some("Zoë".to_owned()),
            ..add(&["sea"])
        };
        let photos = [a.clone(), broken, b.clone()];
        let errors = describe_photos(&photos, &change, false);
        assert!(matches!(errors[..], [SidecarError::Parse { .. }]));
        assert!(load_shared_metadata(&photos).is_err());

        let shared = load_shared_metadata(&[a.clone(), b]).expect("load");
        assert_eq!(shared.creator.as_deref(), Some("Zoë"));
        assert_eq!(shared.keywords, names(&["sea"]));
        assert_eq!(shared.other_keywords, names(&["heron"]));
        assert!(xmp::existing_paths(a.path()).is_empty(), "not asked for");
    }

    #[test]
    fn changed_keywords_go_to_the_xmp_sidecar_with_the_marks_kept() {
        let directory = TestDirectory::new();
        let photo = directory.create_arw("a.arw");
        let id = PhotoId::original(&photo);
        let photos = std::slice::from_ref(&id);
        rohditor_sidecar::update_marks(&id, |marks| marks.with(MarksChange::Rating(4)))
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

    #[test]
    fn the_keywords_of_another_version_go_to_the_xmp_sidecar() {
        let directory = TestDirectory::new();
        let photo = directory.create_arw("a.arw");
        let id = PhotoId::original(&photo);
        write_keywords_to_xmp(&id).expect("nothing to write");
        assert!(xmp::existing_paths(&photo).is_empty());

        assert!(describe_photos(std::slice::from_ref(&id), &add(&["heron"]), true).is_empty());
        rohditor_sidecar::update_photo_metadata(&id, |old| PhotoMetadata {
            keywords: Some(names(&["sea"])),
            ..old
        })
        .expect("another version");
        write_keywords_to_xmp(&id).expect("write");
        let (_, written) = xmp::read_beside(&photo).expect("an XMP sidecar");
        assert_eq!(written.keywords, names(&["sea"]));
    }
}
