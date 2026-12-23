use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use rohditor_image::Orientation;
use rohditor_raw::{
    CaptureMetadata, CfaPattern, EncodedPreview, LevelPattern, PhotometricInterpretation,
    RationalValue, RawDecoder, RawError, RawFileInfo, RawFrame, RawSession,
};

use super::*;
use rohditor_sidecar::marks::{ColorLabel, PhotoMarks, PickFlag};

struct TestDir(PathBuf);

impl TestDir {
    fn new() -> Self {
        static NEXT: AtomicU64 = AtomicU64::new(0);
        let id = NEXT.fetch_add(1, Ordering::Relaxed);
        let path = std::env::temp_dir().join(format!(
            "rohditor-catalog-index-{}-{id}",
            std::process::id()
        ));
        fs::create_dir_all(&path).expect("create test directory");
        Self(path)
    }

    fn path(&self) -> &Path {
        &self.0
    }
}

impl Drop for TestDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

#[derive(Default)]
struct StubDecoder {
    infos: Mutex<HashMap<PathBuf, RawFileInfo>>,
    probe_calls: AtomicUsize,
}

impl StubDecoder {
    fn insert(&self, path: PathBuf, info: RawFileInfo) {
        self.infos.lock().expect("lock").insert(path, info);
    }

    fn remove(&self, path: &Path) {
        self.infos.lock().expect("lock").remove(path);
    }

    fn probe_count(&self) -> usize {
        self.probe_calls.load(Ordering::Relaxed)
    }

    fn reset_probe_count(&self) {
        self.probe_calls.store(0, Ordering::Relaxed);
    }
}

struct StubSession {
    path: PathBuf,
    info: Option<RawFileInfo>,
}

impl RawSession for StubSession {
    fn probe(&mut self) -> Result<RawFileInfo, RawError> {
        self.info.clone().ok_or_else(|| RawError::Unsupported {
            path: self.path.clone(),
            reason: "no stub info".to_owned(),
        })
    }

    fn decode(&mut self) -> Result<RawFrame, RawError> {
        panic!("index must never decode sensor data");
    }

    fn embedded_preview(&mut self) -> Result<Option<EncodedPreview>, RawError> {
        panic!("index must never extract embedded previews");
    }
}

impl RawDecoder for StubDecoder {
    fn open(&self, path: &Path) -> Result<Box<dyn RawSession>, RawError> {
        self.probe_calls.fetch_add(1, Ordering::Relaxed);
        let info = self.infos.lock().expect("lock").get(path).cloned();
        Ok(Box::new(StubSession {
            path: path.to_path_buf(),
            info,
        }))
    }
}

fn stub_info(
    make: &str,
    model: &str,
    lens: Option<&str>,
    captured_at: Option<&str>,
    iso: Option<u32>,
    aperture: Option<(u32, u32)>,
    focal_length: Option<(u32, u32)>,
) -> RawFileInfo {
    RawFileInfo {
        format: "ARW".to_owned(),
        make: make.to_owned(),
        model: model.to_owned(),
        clean_make: make.to_owned(),
        clean_model: model.to_owned(),
        source_size_bytes: 128,
        source_identity: None,
        width: 4000,
        height: 3000,
        components_per_pixel: 1,
        source_bits_per_sample: Some(14),
        decoded_bits_per_sample: 14,
        compression: None,
        active_area: None,
        crop_area: None,
        photometric_interpretation: PhotometricInterpretation::Cfa {
            pattern: CfaPattern {
                name: "RGGB".to_owned(),
                width: 2,
                height: 2,
            },
        },
        black_levels: LevelPattern {
            values: vec![512.0; 4],
            repeat_width: 2,
            repeat_height: 2,
            components_per_pixel: 1,
        },
        white_levels: vec![16383.0],
        as_shot_white_balance: [Some(2.0), Some(1.0), Some(1.5), None],
        xyz_to_camera: [[1.0, 0.0, 0.0]; 4],
        color_matrices: Vec::new(),
        orientation: Orientation::Normal,
        capture: CaptureMetadata {
            iso,
            exposure_time: Some(RationalValue {
                numerator: 1,
                denominator: 250,
            }),
            aperture: aperture.map(|(numerator, denominator)| RationalValue {
                numerator,
                denominator,
            }),
            focal_length: focal_length.map(|(numerator, denominator)| RationalValue {
                numerator,
                denominator,
            }),
            focus_distance: None,
            captured_at: captured_at.map(str::to_owned),
            lens_make: None,
            lens_model: lens.map(str::to_owned),
        },
        embedded_preview: None,
        embedded_lens_correction: None,
        baseline_exposure: None,
    }
}

fn write_raw(path: &Path, bytes: &[u8]) {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).expect("create parent");
    }
    fs::write(path, bytes).expect("write raw");
}

fn write_sidecar(raw: &Path, json: &str) {
    let sidecar = sidecar_path_for(raw).expect("sidecar path");
    fs::write(sidecar, json).expect("write sidecar");
}

#[test]
fn incremental_scan_skips_unchanged_and_updates_sidecars_without_probing() {
    let dir = TestDir::new();
    let root = dir.path().join("library");
    let sub = root.join("2025/trip");
    let a = root.join("A.ARW");
    let b = sub.join("B.DNG");
    let hidden = root.join(".hidden/C.ARW");
    let jpeg = root.join("note.jpg");

    write_raw(&a, b"raw-a");
    write_raw(&b, b"raw-b");
    write_raw(&hidden, b"raw-hidden");
    write_raw(&jpeg, b"jpeg");
    write_sidecar(
        &a,
        r#"{"format_version":1,"marks":{"rating":4,"label":"red","flag":"picked"},"metadata":{"keywords":["Portrait","Street"]}}"#,
    );

    let decoder = StubDecoder::default();
    decoder.insert(
        a.clone(),
        stub_info(
            "Sony",
            "ILCE-7M4",
            Some("FE 35mm F1.8"),
            Some("2025:05:10 14:20:00"),
            Some(400),
            Some((18, 10)),
            Some((35, 1)),
        ),
    );
    decoder.insert(
        b.clone(),
        stub_info(
            "Canon",
            "EOS R5",
            Some("RF 50mm F1.2"),
            Some("2025:06:01 09:00:00"),
            Some(100),
            Some((28, 10)),
            Some((50, 1)),
        ),
    );

    let db_path = dir.path().join("catalog.sqlite");
    let mut index = CatalogIndex::open(&db_path).expect("open");
    assert!(index.needs_rebuild());

    let mut progress_events = Vec::new();
    let first = index
        .scan_roots(
            std::slice::from_ref(&root),
            &decoder,
            &AtomicBool::new(false),
            &mut |p| progress_events.push(p),
        )
        .expect("first scan");
    assert_eq!(
        first,
        ScanReport {
            added: 2,
            updated: 0,
            unchanged: 0,
            removed: 0,
            failed: 0,
        }
    );
    assert_eq!(decoder.probe_count(), 2);
    assert!(!index.needs_rebuild());
    assert!(!progress_events.is_empty());

    // Second scan with nothing changed: zero probes.
    decoder.reset_probe_count();
    let second = index
        .scan_roots(
            std::slice::from_ref(&root),
            &decoder,
            &AtomicBool::new(false),
            &mut |_| {},
        )
        .expect("second scan");
    assert_eq!(
        second,
        ScanReport {
            added: 0,
            updated: 0,
            unchanged: 2,
            removed: 0,
            failed: 0,
        }
    );
    assert_eq!(decoder.probe_count(), 0);

    // Sidecar-only change updates marks and keywords without re-probing RAW.
    write_sidecar(
        &b,
        r#"{"format_version":1,"marks":{"rating":5,"flag":"picked"},"metadata":{"keywords":["Landscape"]}}"#,
    );
    let third = index
        .scan_roots(
            std::slice::from_ref(&root),
            &decoder,
            &AtomicBool::new(false),
            &mut |_| {},
        )
        .expect("third scan");
    assert_eq!(
        third,
        ScanReport {
            added: 0,
            updated: 1,
            unchanged: 1,
            removed: 0,
            failed: 0,
        }
    );
    assert_eq!(decoder.probe_count(), 0);

    let landscape = index
        .query(&IndexQuery {
            keyword: Some("landscape".to_owned()),
            ..IndexQuery::default()
        })
        .expect("query");
    assert_eq!(landscape.len(), 1);
    assert_eq!(landscape[0].path, b);
    assert_eq!(landscape[0].marks.rating, 5);

    // RAW file change re-probes only that file.
    write_raw(&a, b"raw-a-modified-content");
    let fourth = index
        .scan_roots(
            std::slice::from_ref(&root),
            &decoder,
            &AtomicBool::new(false),
            &mut |_| {},
        )
        .expect("fourth scan");
    assert_eq!(fourth.updated, 1);
    assert_eq!(fourth.unchanged, 1);
    assert_eq!(decoder.probe_count(), 1);

    // Deleting a file removes it from the index.
    fs::remove_file(&b).expect("remove b");
    let fifth = index
        .scan_roots(&[root], &decoder, &AtomicBool::new(false), &mut |_| {})
        .expect("fifth scan");
    assert_eq!(fifth.removed, 1);
    assert_eq!(index.stats().expect("stats").photo_count, 1);
}

#[test]
fn offline_roots_keep_rows_while_removed_roots_drop_them() {
    let dir = TestDir::new();
    let mounted = dir.path().join("mounted");
    let removable = dir.path().join("drive");
    let a = mounted.join("A.ARW");
    let b = removable.join("B.ARW");
    write_raw(&a, b"a");
    write_raw(&b, b"b");

    let decoder = StubDecoder::default();
    decoder.insert(
        a.clone(),
        stub_info("Sony", "ILCE-7M4", None, None, Some(100), None, None),
    );
    decoder.insert(
        b.clone(),
        stub_info("Sony", "ILCE-7M4", None, None, Some(200), None, None),
    );

    let mut index = CatalogIndex::open_in_memory().expect("open");
    index
        .scan_roots(
            &[mounted.clone(), removable.clone()],
            &decoder,
            &AtomicBool::new(false),
            &mut |_| {},
        )
        .expect("initial scan");
    assert_eq!(index.stats().expect("stats").photo_count, 2);

    // Unplug the removable drive: root still configured, but path gone on disk.
    fs::remove_dir_all(&removable).expect("unplug");
    let offline_scan = index
        .scan_roots(
            &[mounted.clone(), removable],
            &decoder,
            &AtomicBool::new(false),
            &mut |_| {},
        )
        .expect("offline scan");
    assert_eq!(offline_scan.removed, 0);
    assert_eq!(index.stats().expect("stats").photo_count, 2);

    // User removes the unplugged root from the library: its rows drop.
    let after_removal = index
        .scan_roots(&[mounted], &decoder, &AtomicBool::new(false), &mut |_| {})
        .expect("root removed scan");
    assert_eq!(after_removal.removed, 1);
    assert_eq!(index.stats().expect("stats").photo_count, 1);
}

#[test]
fn queries_filter_by_metadata_marks_keywords_and_exact_camera() {
    let mut index = CatalogIndex::open_in_memory().expect("open");
    let records = vec![
        PhotoRecord {
            path: PathBuf::from("/lib/a_100%_test.arw"),
            copy: None,
            file_name: "a_100%_test.arw".to_owned(),
            raw_stamp: FileStamp {
                size_bytes: 100,
                modified_unix_nanos: Some(1),
            },
            sidecar_stamp: None,
            camera_make: Some("Sony".to_owned()),
            camera_model: Some("ILCE-7".to_owned()),
            camera_label: Some("Sony ILCE-7".to_owned()),
            lens_make: Some("Sony".to_owned()),
            lens_model: Some("FE 35mm F1.8".to_owned()),
            lens_label: Some("Sony FE 35mm F1.8".to_owned()),
            captured_at: Some("2025-05-01 10:00:00".to_owned()),
            iso: Some(100),
            aperture: Some(2.8),
            focal_length: Some(35.0),
            exposure_time: Some(0.004),
            marks: PhotoMarks {
                rating: 3,
                label: Some(ColorLabel::Red),
                flag: PickFlag::Picked,
            },
            keywords: vec!["Street".to_owned(), "Berlin".to_owned()],
        },
        PhotoRecord {
            path: PathBuf::from("/lib/b.arw"),
            copy: None,
            file_name: "b.arw".to_owned(),
            raw_stamp: FileStamp {
                size_bytes: 200,
                modified_unix_nanos: Some(2),
            },
            sidecar_stamp: None,
            camera_make: Some("Sony".to_owned()),
            camera_model: Some("ILCE-7M4".to_owned()),
            camera_label: Some("Sony ILCE-7M4".to_owned()),
            lens_make: Some("Sony".to_owned()),
            lens_model: Some("FE 85mm F1.4 GM".to_owned()),
            lens_label: Some("Sony FE 85mm F1.4 GM".to_owned()),
            captured_at: Some("2025-05-15 18:30:00".to_owned()),
            iso: Some(1600),
            aperture: Some(1.4),
            focal_length: Some(85.0),
            exposure_time: Some(0.001),
            marks: PhotoMarks {
                rating: 5,
                label: Some(ColorLabel::Blue),
                flag: PickFlag::Picked,
            },
            keywords: vec!["Portrait".to_owned()],
        },
        PhotoRecord {
            path: PathBuf::from("/lib/c.nef"),
            copy: None,
            file_name: "c.nef".to_owned(),
            raw_stamp: FileStamp {
                size_bytes: 300,
                modified_unix_nanos: Some(3),
            },
            sidecar_stamp: None,
            camera_make: Some("Nikon".to_owned()),
            camera_model: Some("Z8".to_owned()),
            camera_label: Some("Nikon Z8".to_owned()),
            lens_make: None,
            lens_model: Some("NIKKOR Z 24-70mm f/2.8 S".to_owned()),
            lens_label: Some("NIKKOR Z 24-70mm f/2.8 S".to_owned()),
            captured_at: Some("2024-11-20 08:15:00".to_owned()),
            iso: Some(6400),
            aperture: Some(5.6),
            focal_length: Some(50.0),
            exposure_time: Some(0.01),
            marks: PhotoMarks {
                rating: 1,
                label: None,
                flag: PickFlag::Rejected,
            },
            keywords: Vec::new(),
        },
    ];
    index.upsert_photos_batch(&records).expect("batch insert");

    // Exact camera match does not collide Sony ILCE-7 with Sony ILCE-7M4.
    let a7 = index
        .query(&IndexQuery {
            camera: Some("sony ilce-7".to_owned()),
            ..IndexQuery::default()
        })
        .expect("query");
    assert_eq!(a7.len(), 1);
    assert_eq!(a7[0].file_name, "a_100%_test.arw");

    // Date range includes full day on date_to and normalizes EXIF colons.
    let may = index
        .query(&IndexQuery {
            date_from: Some("2025:05:01".to_owned()),
            date_to: Some("2025-05-15".to_owned()),
            ..IndexQuery::default()
        })
        .expect("query");
    assert_eq!(may.len(), 2);
    assert_eq!(may[0].file_name, "b.arw");
    assert_eq!(may[1].file_name, "a_100%_test.arw");

    // ISO + aperture + focal length + rating + flag + keyword combined.
    let filtered = index
        .query(&IndexQuery {
            iso_min: Some(800),
            iso_max: Some(3200),
            aperture_min: Some(1.4),
            aperture_max: Some(2.0),
            focal_length_min: Some(85.0),
            focal_length_max: Some(85.0),
            min_rating: 4,
            label: Some(ColorLabel::Blue),
            flag: Some(PickFlag::Picked),
            keyword: Some("portrait".to_owned()),
            ..IndexQuery::default()
        })
        .expect("query");
    assert_eq!(filtered.len(), 1);
    assert_eq!(filtered[0].file_name, "b.arw");

    // Free-text LIKE escaping: literal `%` matches only the filename containing `%`.
    let escaped = index
        .query(&IndexQuery {
            text: Some("100%".to_owned()),
            ..IndexQuery::default()
        })
        .expect("query");
    assert_eq!(escaped.len(), 1);
    assert_eq!(escaped[0].file_name, "a_100%_test.arw");

    // Free-text also matches keywords.
    let by_kw = index
        .query(&IndexQuery {
            text: Some("berlin".to_owned()),
            ..IndexQuery::default()
        })
        .expect("query");
    assert_eq!(by_kw.len(), 1);
    assert_eq!(by_kw[0].file_name, "a_100%_test.arw");

    // Facets list all distinct cameras, lenses, keywords.
    let facets = index.facets().expect("facets");
    assert_eq!(
        facets.cameras,
        vec!["Nikon Z8", "Sony ILCE-7", "Sony ILCE-7M4"]
    );
    assert_eq!(facets.keywords, vec!["Berlin", "Portrait", "Street"]);

    // Sidecar update updates marks and keywords immediately.
    let updated = index
        .update_photo_sidecar(
            Path::new("/lib/c.nef"),
            PhotoMarks {
                rating: 4,
                label: Some(ColorLabel::Green),
                flag: PickFlag::Picked,
            },
            &["Architecture".to_owned()],
        )
        .expect("update");
    assert!(updated);
    let arch = index
        .query(&IndexQuery {
            keyword: Some("architecture".to_owned()),
            min_rating: 4,
            ..IndexQuery::default()
        })
        .expect("query");
    assert_eq!(arch.len(), 1);
    assert_eq!(arch[0].file_name, "c.nef");
}

#[test]
fn schema_mismatch_and_corruption_trigger_clean_rebuild() {
    let dir = TestDir::new();
    let db_path = dir.path().join("catalog.sqlite");
    let root = dir.path().join("photos");
    let photo = root.join("one.arw");
    write_raw(&photo, b"raw");
    write_sidecar(&photo, r#"{"format_version":1,"marks":{"rating":3}}"#);

    let decoder = Arc::new(StubDecoder::default());
    decoder.insert(
        photo.clone(),
        stub_info("Fujifilm", "X-T5", None, None, Some(125), None, None),
    );

    // Corrupt file on disk is replaced cleanly.
    fs::write(&db_path, b"this is not a sqlite database").expect("write garbage");
    let mut index = CatalogIndex::open(&db_path).expect("recover corrupt db");
    assert!(index.needs_rebuild());
    index
        .rebuild(
            std::slice::from_ref(&root),
            decoder.as_ref(),
            &AtomicBool::new(false),
            &mut |_| {},
        )
        .expect("rebuild");
    assert_eq!(index.stats().expect("stats").photo_count, 1);
    drop(index);

    // Bump schema user_version to simulate a schema change.
    let conn = rusqlite::Connection::open(&db_path).expect("raw open");
    conn.pragma_update(None, "user_version", INDEX_SCHEMA_VERSION + 1)
        .expect("bump version");
    drop(conn);

    let mut reopened = CatalogIndex::open(&db_path).expect("reopen after schema change");
    assert!(reopened.needs_rebuild());
    assert_eq!(reopened.stats().expect("stats").photo_count, 0);
    reopened
        .scan_roots(
            &[root],
            decoder.as_ref(),
            &AtomicBool::new(false),
            &mut |_| {},
        )
        .expect("rescan");
    let rows = reopened.query(&IndexQuery::default()).expect("query");
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].marks.rating, 3);
}

#[test]
fn scan_folder_updates_only_direct_children_and_drops_deleted_ones() {
    let dir = TestDir::new();
    let root = dir.path().join("shoot");
    let sub = root.join("sub");
    let a = root.join("a.arw");
    let b = root.join("b.arw");
    let c = sub.join("c.arw");
    write_raw(&a, b"a");
    write_raw(&b, b"b");
    write_raw(&c, b"c");

    let decoder = StubDecoder::default();
    for p in [&a, &b, &c] {
        decoder.insert(
            p.clone(),
            stub_info("Sony", "ILCE-7M4", None, None, Some(100), None, None),
        );
    }

    let mut index = CatalogIndex::open_in_memory().expect("open");
    index
        .scan_roots(
            std::slice::from_ref(&root),
            &decoder,
            &AtomicBool::new(false),
            &mut |_| {},
        )
        .expect("scan roots");
    assert_eq!(index.stats().expect("stats").photo_count, 3);

    fs::remove_file(&b).expect("remove b");
    let folder_report = index.scan_folder(&root, &decoder).expect("scan folder");
    assert_eq!(folder_report.removed, 1);
    assert_eq!(folder_report.unchanged, 1);
    // Subfolder photo c is untouched.
    assert_eq!(index.stats().expect("stats").photo_count, 2);
}

#[test]
fn cancelled_rebuild_keeps_existing_rows() {
    let dir = TestDir::new();
    let root = dir.path().join("photos");
    let photo = root.join("one.arw");
    write_raw(&photo, b"raw");

    let decoder = StubDecoder::default();
    decoder.insert(
        photo,
        stub_info("Sony", "ILCE-7M4", None, None, Some(100), None, None),
    );

    let mut index = CatalogIndex::open_in_memory().expect("open");
    index
        .scan_roots(
            std::slice::from_ref(&root),
            &decoder,
            &AtomicBool::new(false),
            &mut |_| {},
        )
        .expect("initial scan");

    // A rebuild that is cancelled up front must not wipe the index.
    let cancelled = AtomicBool::new(true);
    let result = index.rebuild(
        std::slice::from_ref(&root),
        &decoder,
        &cancelled,
        &mut |_| {},
    );
    assert!(matches!(result, Err(IndexError::Cancelled)));
    assert_eq!(index.stats().expect("stats").photo_count, 1);

    // An uncancelled rebuild re-probes every file even though nothing changed.
    decoder.reset_probe_count();
    let report = index
        .rebuild(
            std::slice::from_ref(&root),
            &decoder,
            &AtomicBool::new(false),
            &mut |_| {},
        )
        .expect("rebuild");
    assert_eq!(decoder.probe_count(), 1);
    assert_eq!((report.added, report.updated, report.unchanged), (0, 1, 0));
}

#[test]
fn query_attaches_keywords_only_to_matched_photos() {
    let dir = TestDir::new();
    let root = dir.path().join("photos");
    let decoder = StubDecoder::default();
    for name in ["a.arw", "b.arw"] {
        let photo = root.join(name);
        write_raw(&photo, b"raw");
        write_sidecar(
            &photo,
            &format!(
                r#"{{"format_version":1,"marks":{{}},"metadata":{{"keywords":["kw-{name}"]}}}}"#
            ),
        );
        decoder.insert(
            photo,
            stub_info("Sony", "ILCE-7M4", None, None, Some(100), None, None),
        );
    }
    let mut index = CatalogIndex::open_in_memory().expect("open");
    index
        .scan_roots(
            std::slice::from_ref(&root),
            &decoder,
            &AtomicBool::new(false),
            &mut |_| {},
        )
        .expect("scan");

    let all = index.query(&IndexQuery::default()).expect("query");
    assert_eq!(all.len(), 2);
    assert_eq!(all[0].keywords, vec!["kw-a.arw".to_owned()]);
    assert_eq!(all[1].keywords, vec!["kw-b.arw".to_owned()]);
}

#[cfg(unix)]
#[test]
fn unreadable_subfolder_keeps_its_rows() {
    use std::os::unix::fs::PermissionsExt;

    let dir = TestDir::new();
    let root = dir.path().join("photos");
    let locked = root.join("locked");
    let open = root.join("open.arw");
    let hidden = locked.join("inside.arw");
    write_raw(&open, b"a");
    write_raw(&hidden, b"b");

    let decoder = StubDecoder::default();
    for p in [&open, &hidden] {
        decoder.insert(
            p.clone(),
            stub_info("Sony", "ILCE-7M4", None, None, Some(100), None, None),
        );
    }
    let mut index = CatalogIndex::open_in_memory().expect("open");
    index
        .scan_roots(
            std::slice::from_ref(&root),
            &decoder,
            &AtomicBool::new(false),
            &mut |_| {},
        )
        .expect("first scan");
    assert_eq!(index.stats().expect("stats").photo_count, 2);

    // Make the subfolder unreadable, as a permission error or flaky share would.
    fs::set_permissions(&locked, fs::Permissions::from_mode(0o000)).expect("chmod");
    let still_readable = fs::read_dir(&locked).is_ok(); // running as root ignores modes
    let result = index.scan_roots(
        std::slice::from_ref(&root),
        &decoder,
        &AtomicBool::new(false),
        &mut |_| {},
    );
    fs::set_permissions(&locked, fs::Permissions::from_mode(0o755)).expect("restore");
    let report = result.expect("second scan");

    if !still_readable {
        assert_eq!(report.removed, 0);
    }
    assert_eq!(index.stats().expect("stats").photo_count, 2);
}

#[test]
fn text_search_ignores_case_of_non_ascii_names_and_keywords() {
    let dir = TestDir::new();
    let root = dir.path().join("photos");
    let photo = root.join("Åre-trip.arw");
    write_raw(&photo, b"a");
    write_sidecar(
        &photo,
        r#"{"format_version":1,"marks":{},"metadata":{"keywords":["Zürich"]}}"#,
    );
    let decoder = StubDecoder::default();
    decoder.insert(
        photo,
        stub_info("Sony", "ILCE-7M4", None, None, Some(100), None, None),
    );
    let mut index = CatalogIndex::open_in_memory().expect("open");
    index
        .scan_roots(
            std::slice::from_ref(&root),
            &decoder,
            &AtomicBool::new(false),
            &mut |_| {},
        )
        .expect("scan");

    let search = |text: &str| {
        index
            .query(&IndexQuery {
                text: Some(text.to_owned()),
                ..IndexQuery::default()
            })
            .expect("query")
            .len()
    };
    assert_eq!(search("Åre"), 1);
    assert_eq!(search("åre"), 1, "non-ASCII case is folded");
    assert_eq!(search("ZÜRICH"), 1, "keywords fold non-ASCII case too");
    assert_eq!(search("TRIP"), 1, "ASCII stays case-insensitive");
}

#[test]
fn offline_root_nested_in_a_mounted_root_keeps_its_rows() {
    let dir = TestDir::new();
    let outer = dir.path().join("photos");
    let inner = outer.join("external");
    let a = outer.join("A.ARW");
    let b = inner.join("B.ARW");
    write_raw(&a, b"a");
    write_raw(&b, b"b");

    let decoder = StubDecoder::default();
    for p in [&a, &b] {
        decoder.insert(
            p.clone(),
            stub_info("Sony", "ILCE-7M4", None, None, Some(100), None, None),
        );
    }
    let roots = [outer, inner.clone()];
    let mut index = CatalogIndex::open_in_memory().expect("open");
    index
        .scan_roots(&roots, &decoder, &AtomicBool::new(false), &mut |_| {})
        .expect("initial scan");
    assert_eq!(index.stats().expect("stats").photo_count, 2);

    // Only the inner root goes offline; the outer one is still mounted.
    fs::remove_dir_all(&inner).expect("unplug");
    let report = index
        .scan_roots(&roots, &decoder, &AtomicBool::new(false), &mut |_| {})
        .expect("scan with inner root offline");
    assert_eq!(report.removed, 0);
    assert_eq!(index.stats().expect("stats").photo_count, 2);
}

#[test]
fn rebuild_report_counts_a_new_file_as_added_when_another_probe_fails() {
    let dir = TestDir::new();
    let root = dir.path().join("photos");
    let old = root.join("old.arw");
    let new = root.join("new.arw");
    write_raw(&old, b"old");

    let decoder = StubDecoder::default();
    decoder.insert(
        old.clone(),
        stub_info("Sony", "ILCE-7M4", None, None, Some(100), None, None),
    );
    let mut index = CatalogIndex::open_in_memory().expect("open");
    index
        .scan_roots(
            std::slice::from_ref(&root),
            &decoder,
            &AtomicBool::new(false),
            &mut |_| {},
        )
        .expect("initial scan");

    // The indexed file now fails its header probe, and a new file appears.
    decoder.remove(&old);
    write_raw(&new, b"new");
    decoder.insert(
        new,
        stub_info("Sony", "ILCE-7M4", None, None, Some(100), None, None),
    );
    let report = index
        .rebuild(
            std::slice::from_ref(&root),
            &decoder,
            &AtomicBool::new(false),
            &mut |_| {},
        )
        .expect("rebuild");
    assert_eq!((report.added, report.updated, report.failed), (1, 0, 1));
}

#[test]
fn indexes_virtual_copies_with_independent_marks_keywords_and_xmp_isolation() {
    let dir = TestDir::new();
    let root = dir.path().join("photos");
    let raw = root.join("photo.ARW");
    write_raw(&raw, b"raw");
    let xmp = r#"<x:xmpmeta xmlns:x="adobe:ns:meta/"><rdf:RDF xmlns:rdf="http://www.w3.org/1999/02/22-rdf-syntax-ns#">
        <rdf:Description xmlns:xmp="http://ns.adobe.com/xap/1.0/" xmlns:dc="http://purl.org/dc/elements/1.1/"
          xmp:Rating="4"><dc:subject><rdf:Bag><rdf:li>heron</rdf:li></rdf:Bag></dc:subject>
        </rdf:Description></rdf:RDF></x:xmpmeta>"#;
    fs::write(root.join("photo.xmp"), xmp).expect("write xmp");
    fs::write(
        root.join("photo.ARW.copy-2.rohdit"),
        r#"{"format_version":1,"marks":{"rating":2},"metadata":{"keywords":["bw"]}}"#,
    )
    .expect("write copy 2");

    let decoder = StubDecoder::default();
    decoder.insert(
        raw.clone(),
        stub_info(
            "Sony",
            "ILCE-7M4",
            None,
            Some("2025:05:01 10:00:00"),
            Some(100),
            None,
            None,
        ),
    );

    let mut index = CatalogIndex::open_in_memory().expect("open");
    let report = index
        .scan_roots(
            std::slice::from_ref(&root),
            &decoder,
            &AtomicBool::new(false),
            &mut |_| {},
        )
        .expect("scan");
    assert_eq!(report.added, 2);

    let all = index.query(&IndexQuery::default()).expect("query all");
    assert_eq!(all.len(), 2);
    // Original comes before copy 2.
    assert_eq!(all[0].copy, None);
    assert_eq!(all[0].marks.rating, 4);
    assert_eq!(all[0].keywords, vec!["heron"]);
    assert_eq!(all[1].copy, Some(2));
    assert_eq!(all[1].marks.rating, 2);
    assert_eq!(all[1].keywords, vec!["bw"]);

    // Keyword query matches only the copy.
    let bw = index
        .query(&IndexQuery {
            keyword: Some("bw".to_owned()),
            ..IndexQuery::default()
        })
        .expect("query bw");
    assert_eq!(bw.len(), 1);
    assert_eq!(bw[0].copy, Some(2));

    // Delete copy sidecar and rescan: only copy row is removed.
    fs::remove_file(root.join("photo.ARW.copy-2.rohdit")).expect("delete copy");
    let report = index.scan_folder(&root, &decoder).expect("rescan folder");
    assert_eq!(report.removed, 1);
    let left = index.query(&IndexQuery::default()).expect("query left");
    assert_eq!(left.len(), 1);
    assert_eq!(left[0].copy, None);
}
