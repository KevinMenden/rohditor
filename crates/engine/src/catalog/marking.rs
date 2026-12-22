//! Rating, labelling and flagging photos: the sidecars hold the marks, and the catalog
//! shows them.

use super::CatalogState;
use rohditor_sidecar::marks::{ColorLabel, MarksChange, PhotoMarks};
use rohditor_sidecar::xmp::XmpUpdate;
use rohditor_sidecar::xmp::write_xmp_sidecar;
use rohditor_sidecar::{PhotoId, SidecarError};

/// The marks of `photos`: as the catalog shows them, or from the sidecars of
/// photos it does not show. A sidecar that cannot be read counts as unmarked.
pub fn current_marks(catalog: &CatalogState, photos: &[PhotoId]) -> Vec<PhotoMarks> {
    photos
        .iter()
        .map(|photo| {
            let shown = catalog.entry_index_for_id(photo);
            shown
                .and_then(|index| catalog.marks(index))
                .unwrap_or_else(|| rohditor_sidecar::load_marks(photo).unwrap_or_default())
        })
        .collect()
}

/// The change that toggles `label` on `photos` (see [`MarksChange::toggle_label`]).
pub fn toggle_label(catalog: &CatalogState, photos: &[PhotoId], label: ColorLabel) -> MarksChange {
    MarksChange::toggle_label(label, current_marks(catalog, photos))
}

/// Write `change` to the sidecars of `photos` and show the new marks in
/// `catalog`. With `write_xmp`, the new marks also go to the XMP sidecar beside each original
/// photo (virtual copies never write XMP sidecars). Every photo is tried; the errors of those
/// that failed are returned.
pub fn mark_photos(
    catalog: &mut CatalogState,
    photos: &[PhotoId],
    change: MarksChange,
    write_xmp: bool,
) -> Vec<SidecarError> {
    let mut errors = Vec::new();
    for photo in photos {
        match rohditor_sidecar::update_marks(photo, |marks| marks.with(change)) {
            Ok(marks) => {
                catalog.set_marks(photo, marks);
                if write_xmp && photo.is_original() {
                    let update = XmpUpdate {
                        marks,
                        keywords: None,
                    };
                    errors.extend(write_xmp_sidecar(photo.path(), &update).err());
                }
            }
            Err(error) => errors.push(error),
        }
    }
    errors
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;

    use rohditor_catalog::scan_photo_ids;
    use rohditor_sidecar::marks::PickFlag;

    use super::*;
    use crate::catalog::test_directory::TestDirectory;
    use crate::catalog::{CatalogEvent, CatalogSource};

    fn show(catalog: &mut CatalogState, photos: &[PhotoId]) {
        let source = CatalogSource::Album {
            name: "Picks".to_owned(),
            photos: photos.to_vec(),
        };
        catalog.apply_event(CatalogEvent::ScanStarted {
            generation: 1,
            source,
        });
        let marks = photos
            .iter()
            .map(|photo| {
                (
                    photo.clone(),
                    rohditor_sidecar::load_marks(photo).expect("read marks"),
                )
            })
            .collect::<HashMap<_, _>>();
        catalog.apply_event(CatalogEvent::ScanEntries {
            generation: 1,
            files: scan_photo_ids(photos),
            marks,
        });
    }

    #[test]
    fn a_multi_selection_is_rated_on_disk_and_in_the_catalog() {
        let directory = TestDirectory::new();
        let [a, b, c] =
            ["a.arw", "b.arw", "c.arw"].map(|name| PhotoId::original(directory.create_arw(name)));
        let mut catalog = CatalogState::default();
        show(&mut catalog, &[a.clone(), b.clone(), c.clone()]);

        let selection = [a.clone(), c.clone()];
        assert!(mark_photos(&mut catalog, &selection, MarksChange::Rating(4), false).is_empty());
        let ratings = |catalog: &CatalogState| {
            (0..3)
                .map(|index| catalog.marks(index).expect("shown").rating)
                .collect::<Vec<_>>()
        };
        assert_eq!(ratings(&catalog), [4, 0, 4]);
        assert_eq!(
            rohditor_sidecar::load_marks(&c).expect("read marks").rating,
            4
        );
        assert_eq!(
            rohditor_sidecar::load_marks(&b).expect("read marks").rating,
            0
        );

        // Cleared again, and the sidecars that held only the rating are gone.
        assert!(mark_photos(&mut catalog, &selection, MarksChange::Rating(0), false).is_empty());
        assert_eq!(ratings(&catalog), [0, 0, 0]);
        assert!(
            !rohditor_sidecar::sidecar_path(&a)
                .expect("sidecar path")
                .exists()
        );
    }

    #[test]
    fn labels_toggle_on_the_selection_and_survive_showing_the_photos_again() {
        let directory = TestDirectory::new();
        let [a, b] = ["a.arw", "b.arw"].map(|name| PhotoId::original(directory.create_arw(name)));
        let photos = [a.clone(), b.clone()];
        let mut catalog = CatalogState::default();
        show(&mut catalog, &photos);

        mark_photos(
            &mut catalog,
            std::slice::from_ref(&a),
            MarksChange::Label(Some(ColorLabel::Red)),
            false,
        );
        let change = toggle_label(&catalog, &photos, ColorLabel::Red);
        assert_eq!(
            change,
            MarksChange::Label(Some(ColorLabel::Red)),
            "b has none"
        );
        mark_photos(&mut catalog, &photos, change, false);

        let mut reopened = CatalogState::default();
        show(&mut reopened, &photos);
        let labels = |catalog: &CatalogState| {
            (0..2)
                .map(|index| catalog.marks(index).expect("shown").label)
                .collect::<Vec<_>>()
        };
        assert_eq!(labels(&reopened), [Some(ColorLabel::Red); 2]);

        let change = toggle_label(&reopened, &photos, ColorLabel::Red);
        assert_eq!(change, MarksChange::Label(None), "both have it");
        mark_photos(&mut reopened, &photos, change, false);
        assert_eq!(labels(&reopened), [None, None]);
    }

    #[test]
    fn photos_not_shown_are_marked_on_disk_and_the_failures_reported() {
        let directory = TestDirectory::new();
        let elsewhere = PhotoId::original(directory.create_arw("elsewhere.arw"));
        let broken = PhotoId::original(directory.create_arw("broken.arw"));
        let sidecar = rohditor_sidecar::sidecar_path(&broken).expect("sidecar path");
        std::fs::write(sidecar, b"not json").expect("break the sidecar");
        let mut catalog = CatalogState::default();

        let errors = mark_photos(
            &mut catalog,
            &[elsewhere.clone(), broken],
            MarksChange::Rating(2),
            false,
        );
        assert_eq!(errors.len(), 1);
        assert!(matches!(errors[0], SidecarError::Parse { .. }));
        assert_eq!(current_marks(&catalog, &[elsewhere])[0].rating, 2);
    }

    const LIGHTROOM_XMP: &str = concat!(
        "<x:xmpmeta xmlns:x=\"adobe:ns:meta/\"><rdf:RDF xmlns:rdf=\"http://www.w3.org/1999/02/22-rdf-syntax-ns#\">\n",
        " <rdf:Description rdf:about=\"\" xmlns:xmp=\"http://ns.adobe.com/xap/1.0/\"\n",
        "   xmlns:crs=\"http://ns.adobe.com/camera-raw-settings/1.0/\"\n",
        "   xmp:Rating=\"3\" xmp:Label=\"Blue\" crs:Exposure2012=\"+0.50\"/>\n",
        "</rdf:RDF></x:xmpmeta>\n",
    );

    #[test]
    fn a_photo_without_marks_shows_its_xmp_marks_until_they_are_changed_here() {
        let directory = TestDirectory::new();
        let photo = directory.create_arw("a.arw");
        let id = PhotoId::original(&photo);
        std::fs::write(photo.with_extension("xmp"), LIGHTROOM_XMP).expect("write xmp");
        let marks = rohditor_sidecar::load_marks(&id).expect("read marks");
        assert_eq!((marks.rating, marks.label), (3, Some(ColorLabel::Blue)));
        // Reading imports nothing: no sidecar of ours appears.
        assert!(!rohditor_sidecar::sidecar_path(&id).expect("path").exists());

        let mut catalog = CatalogState::default();
        assert!(
            mark_photos(
                &mut catalog,
                std::slice::from_ref(&id),
                MarksChange::Rating(5),
                false
            )
            .is_empty()
        );
        let marks = rohditor_sidecar::load_marks(&id).expect("read marks");
        assert_eq!((marks.rating, marks.label), (5, Some(ColorLabel::Blue)));

        // Taking everything away does not bring the XMP file's marks back.
        mark_photos(
            &mut catalog,
            std::slice::from_ref(&id),
            MarksChange::Rating(0),
            false,
        );
        mark_photos(
            &mut catalog,
            std::slice::from_ref(&id),
            MarksChange::Label(None),
            false,
        );
        assert!(
            rohditor_sidecar::load_marks(&id)
                .expect("read marks")
                .is_unmarked()
        );
        // The XMP file itself was never written.
        let xmp = std::fs::read_to_string(photo.with_extension("xmp")).expect("read xmp");
        assert_eq!(xmp, LIGHTROOM_XMP);
    }

    #[test]
    fn marks_are_written_to_the_xmp_sidecar_only_when_asked() {
        let directory = TestDirectory::new();
        let photo = directory.create_arw("a.arw");
        let id = PhotoId::original(&photo);
        let xmp_path = photo.with_extension("xmp");
        std::fs::write(&xmp_path, LIGHTROOM_XMP).expect("write xmp");
        let mut catalog = CatalogState::default();

        mark_photos(
            &mut catalog,
            std::slice::from_ref(&id),
            MarksChange::Rating(1),
            false,
        );
        assert_eq!(
            std::fs::read_to_string(&xmp_path).expect("read"),
            LIGHTROOM_XMP
        );

        let errors = mark_photos(
            &mut catalog,
            std::slice::from_ref(&id),
            MarksChange::Rating(2),
            true,
        );
        assert!(errors.is_empty(), "{errors:?}");
        // Only the rating changed; the develop settings and the label are as they were.
        assert_eq!(
            std::fs::read_to_string(&xmp_path).expect("read"),
            LIGHTROOM_XMP.replace("xmp:Rating=\"3\"", "xmp:Rating=\"2\"")
        );

        // A flag has no XMP property, so nothing is rewritten for it.
        mark_photos(
            &mut catalog,
            &[id],
            MarksChange::Flag(PickFlag::Picked),
            true,
        );
        assert_eq!(
            std::fs::read_to_string(&xmp_path).expect("read"),
            LIGHTROOM_XMP.replace("xmp:Rating=\"3\"", "xmp:Rating=\"2\"")
        );
    }
}
