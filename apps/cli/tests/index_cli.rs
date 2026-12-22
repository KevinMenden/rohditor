//! End-to-end tests of `rohditor-cli index` (`rebuild`, `scan`, `query`, `stats`)
//! through the real binary.

use std::error::Error;
use std::fs;
use std::path::PathBuf;
use std::process::{Command, Output};
use std::sync::atomic::{AtomicU64, Ordering};

use rohditor_catalog::index::{CatalogIndex, FileStamp, IndexedPhoto, PhotoRecord};
use rohditor_catalog::marks::{ColorLabel, PhotoMarks, PickFlag};

type TestResult = Result<(), Box<dyn Error>>;

static NEXT_DIR: AtomicU64 = AtomicU64::new(0);

struct Scratch {
    root: PathBuf,
    db: PathBuf,
    library: PathBuf,
}

impl Scratch {
    fn new(label: &str) -> Result<Self, Box<dyn Error>> {
        let seq = NEXT_DIR.fetch_add(1, Ordering::Relaxed);
        let root = std::env::temp_dir().join(format!(
            "rohditor-cli-index-{label}-{}-{seq}",
            std::process::id()
        ));
        let library = root.join("library");
        fs::create_dir_all(&library)?;
        let db = root.join("catalog.sqlite");
        Ok(Self { root, db, library })
    }

    fn run(&self, args: &[&str]) -> Result<Output, std::io::Error> {
        Command::new(env!("CARGO_BIN_EXE_rohditor-cli"))
            .arg("index")
            .args(args)
            .output()
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.root);
    }
}

fn stdout(output: &Output) -> String {
    String::from_utf8_lossy(&output.stdout).into_owned()
}

fn stderr(output: &Output) -> String {
    String::from_utf8_lossy(&output.stderr).into_owned()
}

#[test]
fn query_and_stats_work_via_cli_binary() -> TestResult {
    let scratch = Scratch::new("query")?;
    let mut index = CatalogIndex::open(&scratch.db)?;
    index.upsert_photos_batch(&[
        PhotoRecord {
            path: scratch.library.join("a.arw"),
            copy: None,
            file_name: "a.arw".to_owned(),
            raw_stamp: FileStamp {
                size_bytes: 100,
                modified_unix_nanos: Some(1),
            },
            sidecar_stamp: None,
            camera_make: Some("Sony".to_owned()),
            camera_model: Some("ILCE-7M4".to_owned()),
            camera_label: Some("Sony ILCE-7M4".to_owned()),
            lens_make: None,
            lens_model: Some("FE 35mm F1.8".to_owned()),
            lens_label: Some("FE 35mm F1.8".to_owned()),
            captured_at: Some("2025-05-01 12:00:00".to_owned()),
            iso: Some(400),
            aperture: Some(2.8),
            focal_length: Some(35.0),
            exposure_time: Some(0.004),
            marks: PhotoMarks {
                rating: 5,
                label: Some(ColorLabel::Blue),
                flag: PickFlag::Picked,
            },
            keywords: vec!["Street".to_owned()],
        },
        PhotoRecord {
            path: scratch.library.join("b.dng"),
            copy: None,
            file_name: "b.dng".to_owned(),
            raw_stamp: FileStamp {
                size_bytes: 200,
                modified_unix_nanos: Some(2),
            },
            sidecar_stamp: None,
            camera_make: Some("Canon".to_owned()),
            camera_model: Some("EOS R5".to_owned()),
            camera_label: Some("Canon EOS R5".to_owned()),
            lens_make: None,
            lens_model: Some("RF 50mm F1.2".to_owned()),
            lens_label: Some("RF 50mm F1.2".to_owned()),
            captured_at: Some("2024-08-10 09:00:00".to_owned()),
            iso: Some(1600),
            aperture: Some(1.2),
            focal_length: Some(50.0),
            exposure_time: Some(0.001),
            marks: PhotoMarks {
                rating: 2,
                label: None,
                flag: PickFlag::Rejected,
            },
            keywords: vec!["Portrait".to_owned()],
        },
    ])?;
    drop(index);

    let db_str = scratch.db.to_string_lossy().into_owned();
    let stats = scratch.run(&["stats", "--db", &db_str])?;
    assert!(stats.status.success(), "{}", stderr(&stats));
    assert!(stdout(&stats).contains("photos: 2"), "{}", stdout(&stats));

    let queried = scratch.run(&[
        "query",
        "--db",
        &db_str,
        "--camera",
        "Sony ILCE-7M4",
        "--iso-min",
        "200",
        "--iso-max",
        "800",
        "--min-rating",
        "4",
        "--label",
        "blue",
        "--flag",
        "picked",
        "--keyword",
        "street",
        "--json",
    ])?;
    assert!(queried.status.success(), "{}", stderr(&queried));
    let results: Vec<IndexedPhoto> = serde_json::from_str(&stdout(&queried))?;
    assert_eq!(results.len(), 1);
    assert_eq!(results[0].file_name, "a.arw");

    // Rebuilding against an empty library folder clears the old rows cleanly.
    let lib_str = scratch.library.to_string_lossy().into_owned();
    let rebuilt = scratch.run(&["rebuild", "--db", &db_str, &lib_str, "--json"])?;
    assert!(rebuilt.status.success(), "{}", stderr(&rebuilt));
    let stats_after = scratch.run(&["stats", "--db", &db_str])?;
    assert!(
        stdout(&stats_after).contains("photos: 0"),
        "{}",
        stdout(&stats_after)
    );

    Ok(())
}
