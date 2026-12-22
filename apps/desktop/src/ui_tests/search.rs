//! Gallery search bar, structured filters, smart collections, and Library settings.

use rohditor_catalog::index::{CatalogIndex, FileStamp, PhotoRecord};
use rohditor_sidecar::marks::{ColorLabel, PhotoMarks, PickFlag};

use super::files::scratch_tree;
use super::presets::type_text;
use super::*;

/// An index in `config` that has the photos of a `scratch_tree`, which cannot be read themselves.
pub(super) fn populate_index(config: &Path, folder: &Path) {
    let db = config.join("data/catalog.sqlite");
    let mut index = CatalogIndex::open(&db).expect("open test index");
    let make_record = |name: &str,
                       camera: &str,
                       lens: &str,
                       date: &str,
                       iso: u32,
                       aperture: f64,
                       focal: f64,
                       marks: PhotoMarks,
                       keywords: &[&str]| {
        let path = folder.join(name);
        let meta = std::fs::metadata(&path).expect("raw exists");
        let modified = meta
            .modified()
            .ok()
            .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
            .and_then(|d| i64::try_from(d.as_nanos()).ok());
        PhotoRecord {
            path,
            copy: None,
            file_name: name.to_owned(),
            raw_stamp: FileStamp {
                size_bytes: i64::try_from(meta.len()).unwrap_or(0),
                modified_unix_nanos: modified,
            },
            sidecar_stamp: None,
            camera_make: None,
            camera_model: None,
            camera_label: Some(camera.to_owned()),
            lens_make: None,
            lens_model: Some(lens.to_owned()),
            lens_label: Some(lens.to_owned()),
            captured_at: Some(date.to_owned()),
            iso: Some(iso),
            aperture: Some(aperture),
            focal_length: Some(focal),
            exposure_time: Some(0.004),
            marks,
            keywords: keywords.iter().map(|s| (*s).to_owned()).collect(),
        }
    };

    let records = vec![
        make_record(
            "a.arw",
            "Sony ILCE-7M4",
            "Sony FE 35mm F1.8",
            "2025-05-01 10:00:00",
            100,
            1.8,
            35.0,
            PhotoMarks {
                rating: 5,
                label: Some(ColorLabel::Blue),
                flag: PickFlag::Picked,
            },
            &["Street", "Berlin"],
        ),
        make_record(
            "b.arw",
            "Canon EOS R5",
            "Canon RF 50mm F1.2L",
            "2025-06-15 16:30:00",
            1600,
            2.8,
            50.0,
            PhotoMarks {
                rating: 2,
                label: Some(ColorLabel::Red),
                flag: PickFlag::Unflagged,
            },
            &["Portrait"],
        ),
        make_record(
            "c.arw",
            "Sony ILCE-7M4",
            "Sony FE 85mm F1.4 GM",
            "2024-11-20 08:00:00",
            400,
            1.4,
            85.0,
            PhotoMarks {
                rating: 4,
                label: None,
                flag: PickFlag::Picked,
            },
            &["Portrait", "Berlin"],
        ),
    ];
    index.upsert_photos_batch(&records).expect("seed index");
}

#[test]
#[ignore = "requires a wgpu adapter"]
fn gallery_search_filters_and_smart_collections_work_end_to_end() {
    let trip = scratch_tree("gallery-search");
    let config = scratch_config();
    populate_index(&config, &trip);

    let mut harness = Harness::start_in(config, WINDOW, device::engine_context, None, None);
    harness.wait_for_library("index ready", |library| {
        library.index_state().stats.photo_count == 3
    });

    // Open Gallery via keyboard shortcut and inspect search + filters UI.
    harness.keys("g");
    harness.find("gallery");
    harness.find("gallery-search");
    harness.click("gallery-filters-toggle");
    harness.find("gallery-filters-bar");
    harness.capture("gallery-search-filters");

    // Filter by camera dropdown -> 2 Sony photos.
    harness.click("dropdown:filter-camera");
    harness.draw();
    harness.click("menu:Sony ILCE-7M4");
    harness.wait_for_library("sony search results", |library| {
        !library.scanning() && library.len() == 2
    });
    harness.draw();
    harness.find("thumbnail:a.arw");
    harness.find("thumbnail:c.arw");
    assert_eq!(harness.lookup("thumbnail:b.arw"), None);
    harness.capture("gallery-search-results");

    // Save the active search as a Smart Collection.
    harness.click("button:gallery-save-smart-collection");
    type_text(&mut harness, "sony");
    harness.keys("enter");
    harness.wait_for_library("smart collection shown", |library| {
        library.shown_smart_collection() == Some("sony") && library.len() == 2
    });

    // Verify Smart Collection appears beside Albums in the Albums tab.
    harness.click("tab:Albums");
    harness.find("smart-collection:sony");
    harness.capture("smart-collections-panel");

    // Clear search returns out of search mode.
    harness.click("button:gallery-clear-search");
    harness.wait_for_library("search cleared", |library| !library.is_searching());

    // Clicking the Smart Collection re-runs it and shows the 2 Sony photos again.
    harness.click("smart-collection:sony");
    harness.wait_for_library("smart collection reopened", |library| {
        library.shown_smart_collection() == Some("sony")
            && !library.scanning()
            && library.len() == 2
    });

    // Rename and delete via context menu.
    harness.right_click("smart-collection:sony");
    harness.click("menu:Rename…");
    type_text(&mut harness, "keepers");
    harness.keys("enter");
    harness.find("smart-collection:keepers");

    harness.right_click("smart-collection:keepers");
    harness.click("menu:Delete…");
    harness.click("button:accept");
    assert_eq!(harness.lookup("smart-collection:keepers"), None);
}

#[test]
#[ignore = "requires a wgpu adapter"]
fn settings_library_section_shows_folders_and_index_controls() {
    let trip = scratch_tree("settings-library-folders");
    let config = scratch_config();
    populate_index(&config, &trip);

    let mut harness = Harness::start_in(config, WINDOW, device::engine_context, None, None);
    harness.wait_for_library("index ready", |library| {
        library.index_state().stats.photo_count == 3
    });
    harness.open_folder(&trip);

    harness.keys("secondary-,");
    harness.find("settings-dialog");
    harness.click("settings-section:Library");
    harness.find("setting:Library folders");
    harness.find("library-folder:0");
    harness.find("setting:Search index");
    harness.find("button:rescan-index");
    harness.find("button:rebuild-index");
    harness.find("setting:Auto-advance");
    harness.capture("settings-library");
}
