//! `index`: rebuild, scan, query, and inspect the SQLite catalog **Index**.
//!
//! By default uses the shared app data database (`AppDirs::locate().catalog_index()`)
//! and the library folders from `library.json`; pass `--db` and explicit folders
//! to test or script against any location.

use std::fmt::Write as _;
use std::path::{Path, PathBuf};
use std::sync::atomic::AtomicBool;

use anyhow::{Context, Result, bail};
use clap::Subcommand;
use rohditor_app_dirs::AppDirs;
use rohditor_catalog::index::{CatalogIndex, IndexQuery, IndexStats, IndexedPhoto, ScanReport};
use rohditor_catalog::marks::{ColorLabel, PickFlag};
use rohditor_engine::library_file;
use rohditor_raw::RawlerDecoder;

use super::output::write_stdout;

// Parsed once at startup; boxing the `Query` arguments would only add noise.
#[allow(clippy::large_enum_variant)]
#[derive(Debug, Subcommand)]
pub(super) enum IndexCommand {
    /// Re-probe every RAW file and sidecar in the library folders, ignoring stored file stamps.
    Rebuild {
        /// Path to the SQLite index database (defaults to Rohditor's app data database).
        #[arg(long, value_name = "FILE")]
        db: Option<PathBuf>,

        /// Library root folders to index (defaults to the folders saved in library.json).
        #[arg(value_name = "FOLDER")]
        folders: Vec<PathBuf>,

        /// Emit machine-readable JSON.
        #[arg(long)]
        json: bool,
    },

    /// Incrementally scan library folders, skipping unchanged RAW files and sidecars.
    Scan {
        /// Path to the SQLite index database (defaults to Rohditor's app data database).
        #[arg(long, value_name = "FILE")]
        db: Option<PathBuf>,

        /// Library root folders to scan (defaults to the folders saved in library.json).
        #[arg(value_name = "FOLDER")]
        folders: Vec<PathBuf>,

        /// Emit machine-readable JSON.
        #[arg(long)]
        json: bool,
    },

    /// Query the catalog index by capture metadata, marks, keywords, or free text.
    Query {
        /// Path to the SQLite index database (defaults to Rohditor's app data database).
        #[arg(long, value_name = "FILE")]
        db: Option<PathBuf>,

        /// Free-text match against filename, path, camera, lens, or keywords.
        #[arg(long)]
        text: Option<String>,

        /// Filter by camera label (exact, case-insensitive, e.g. "Sony ILCE-7M4").
        #[arg(long)]
        camera: Option<String>,

        /// Filter by lens label (exact, case-insensitive).
        #[arg(long)]
        lens: Option<String>,

        /// Minimum capture date, inclusive (YYYY-MM-DD or YYYY-MM-DD HH:MM:SS).
        #[arg(long)]
        date_from: Option<String>,

        /// Maximum capture date, inclusive (YYYY-MM-DD or YYYY-MM-DD HH:MM:SS).
        #[arg(long)]
        date_to: Option<String>,

        /// Minimum ISO sensitivity (inclusive).
        #[arg(long)]
        iso_min: Option<u32>,

        /// Maximum ISO sensitivity (inclusive).
        #[arg(long)]
        iso_max: Option<u32>,

        /// Minimum aperture f-number (inclusive).
        #[arg(long)]
        aperture_min: Option<f64>,

        /// Maximum aperture f-number (inclusive).
        #[arg(long)]
        aperture_max: Option<f64>,

        /// Minimum focal length in mm (inclusive).
        #[arg(long)]
        focal_min: Option<f64>,

        /// Maximum focal length in mm (inclusive).
        #[arg(long)]
        focal_max: Option<f64>,

        /// Minimum star rating (0-5).
        #[arg(long, default_value_t = 0)]
        min_rating: u8,

        /// Filter by color label (red, yellow, green, blue, purple).
        #[arg(long, value_parser = parse_color_label)]
        label: Option<ColorLabel>,

        /// Filter by pick flag (picked, rejected, unflagged).
        #[arg(long, value_parser = parse_pick_flag)]
        flag: Option<PickFlag>,

        /// Filter by keyword (exact, case-insensitive).
        #[arg(long)]
        keyword: Option<String>,

        /// Emit machine-readable JSON.
        #[arg(long)]
        json: bool,
    },

    /// Print summary counts and database size for the catalog index.
    Stats {
        /// Path to the SQLite index database (defaults to Rohditor's app data database).
        #[arg(long, value_name = "FILE")]
        db: Option<PathBuf>,

        /// Emit machine-readable JSON.
        #[arg(long)]
        json: bool,
    },
}

pub(super) fn index(command: &IndexCommand) -> Result<()> {
    let directories = AppDirs::locate();
    match command {
        IndexCommand::Rebuild { db, folders, json } => {
            let db_path = resolve_db_path(db.as_deref(), &directories)?;
            let roots = resolve_roots(folders, &directories)?;
            let mut catalog = CatalogIndex::open(&db_path)
                .with_context(|| format!("could not open index {}", db_path.display()))?;
            let decoder = RawlerDecoder::default();
            let report = catalog.rebuild(&roots, &decoder, &AtomicBool::new(false), &mut |_| {})?;
            let stats = catalog.stats()?;
            write_stdout(&format_scan_output(&db_path, report, &stats, *json)?)
        }
        IndexCommand::Scan { db, folders, json } => {
            let db_path = resolve_db_path(db.as_deref(), &directories)?;
            let roots = resolve_roots(folders, &directories)?;
            let mut catalog = CatalogIndex::open(&db_path)
                .with_context(|| format!("could not open index {}", db_path.display()))?;
            let decoder = RawlerDecoder::default();
            let report =
                catalog.scan_roots(&roots, &decoder, &AtomicBool::new(false), &mut |_| {})?;
            let stats = catalog.stats()?;
            write_stdout(&format_scan_output(&db_path, report, &stats, *json)?)
        }
        IndexCommand::Query {
            db,
            text,
            camera,
            lens,
            date_from,
            date_to,
            iso_min,
            iso_max,
            aperture_min,
            aperture_max,
            focal_min,
            focal_max,
            min_rating,
            label,
            flag,
            keyword,
            json,
        } => {
            let db_path = resolve_db_path(db.as_deref(), &directories)?;
            let catalog = open_existing(&db_path)?;
            let query = IndexQuery {
                text: text.clone(),
                camera: camera.clone(),
                lens: lens.clone(),
                date_from: date_from.clone(),
                date_to: date_to.clone(),
                iso_min: *iso_min,
                iso_max: *iso_max,
                aperture_min: *aperture_min,
                aperture_max: *aperture_max,
                focal_length_min: *focal_min,
                focal_length_max: *focal_max,
                min_rating: *min_rating,
                label: *label,
                flag: *flag,
                keyword: keyword.clone(),
            };
            let photos = catalog.query(&query)?;
            write_stdout(&format_query_output(&photos, *json)?)
        }
        IndexCommand::Stats { db, json } => {
            let db_path = resolve_db_path(db.as_deref(), &directories)?;
            let catalog = open_existing(&db_path)?;
            let stats = catalog.stats()?;
            write_stdout(&format_stats_output(&db_path, &stats, *json)?)
        }
    }
}

fn resolve_db_path(explicit: Option<&Path>, directories: &AppDirs) -> Result<PathBuf> {
    if let Some(path) = explicit {
        return Ok(path.to_path_buf());
    }
    if let Some(path) = directories.catalog_index() {
        return Ok(path);
    }
    bail!("could not determine the Rohditor data directory; pass --db <FILE>")
}

/// Open an index that must already exist, so read-only commands never create an empty
/// database (a mistyped `--db` would otherwise report zero photos).
fn open_existing(db_path: &Path) -> Result<CatalogIndex> {
    if !db_path.exists() {
        bail!(
            "index {} not found; run `rohditor index scan` first",
            db_path.display()
        );
    }
    CatalogIndex::open(db_path)
        .with_context(|| format!("could not open index {}", db_path.display()))
}

/// The folders to index: the explicit ones, else the library roots from the settings.
///
/// An empty list is an error: a scan treats rows outside every root as stale, so scanning
/// "no roots" would delete the whole index.
fn resolve_roots(explicit: &[PathBuf], directories: &AppDirs) -> Result<Vec<PathBuf>> {
    let roots = if explicit.is_empty() {
        directories
            .config
            .as_deref()
            .map(library_file::load)
            .map(|file| file.roots)
            .unwrap_or_default()
    } else {
        explicit.to_vec()
    };
    if roots.is_empty() {
        bail!("no library folders configured; pass FOLDER arguments");
    }
    Ok(roots)
}

fn parse_color_label(value: &str) -> Result<ColorLabel, String> {
    ColorLabel::from_stable_name(value)
        .ok_or_else(|| format!("{value:?} is not red, yellow, green, blue, or purple"))
}

fn parse_pick_flag(value: &str) -> Result<PickFlag, String> {
    PickFlag::from_stable_name(value)
        .ok_or_else(|| format!("{value:?} is not picked, rejected, or unflagged"))
}

fn format_scan_output(
    db_path: &Path,
    report: ScanReport,
    stats: &IndexStats,
    json: bool,
) -> Result<String> {
    if json {
        return Ok(serde_json::to_string_pretty(&serde_json::json!({
            "database": db_path,
            "report": report,
            "stats": stats,
        }))?);
    }
    Ok(format!(
        "index: {}\nadded: {}, updated: {}, unchanged: {}, removed: {}, failed: {}\ntotal indexed: {}",
        db_path.display(),
        report.added,
        report.updated,
        report.unchanged,
        report.removed,
        report.failed,
        stats.photo_count
    ))
}

fn format_query_output(photos: &[IndexedPhoto], json: bool) -> Result<String> {
    if json {
        return Ok(serde_json::to_string_pretty(photos)?);
    }
    if photos.is_empty() {
        return Ok("0 matching photos".to_owned());
    }
    let mut out = String::new();
    for photo in photos {
        let _ = write!(out, "{}", photo.path.display());
        if let Some(date) = &photo.captured_at {
            let _ = write!(out, "\t{date}");
        }
        if let Some(camera) = &photo.camera_label {
            let _ = write!(out, "\t{camera}");
        }
        if let Some(iso) = photo.iso {
            let _ = write!(out, "\tISO {iso}");
        }
        if photo.marks.rating > 0 {
            let _ = write!(out, "\t{}★", photo.marks.rating);
        }
        out.push('\n');
    }
    out.pop();
    Ok(out)
}

fn format_stats_output(db_path: &Path, stats: &IndexStats, json: bool) -> Result<String> {
    if json {
        return Ok(serde_json::to_string_pretty(&serde_json::json!({
            "database": db_path,
            "stats": stats,
        }))?);
    }
    let size = stats
        .database_bytes
        .map_or_else(|| "unknown".to_owned(), |bytes| format!("{bytes} bytes"));
    Ok(format!(
        "index: {}\nphotos: {}\ncameras: {}\nlenses: {}\nkeywords: {}\nschema version: {}\nsize: {size}",
        db_path.display(),
        stats.photo_count,
        stats.camera_count,
        stats.lens_count,
        stats.keyword_count,
        stats.schema_version,
    ))
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::sync::atomic::{AtomicU64, Ordering};

    use rohditor_catalog::index::{FileStamp, PhotoRecord};
    use rohditor_catalog::marks::PhotoMarks;

    use super::*;

    fn scratch_dir() -> PathBuf {
        static NEXT: AtomicU64 = AtomicU64::new(0);
        let id = NEXT.fetch_add(1, Ordering::Relaxed);
        let path =
            std::env::temp_dir().join(format!("rohditor-cli-index-{}-{id}", std::process::id()));
        fs::create_dir_all(&path).expect("create scratch dir");
        path
    }

    #[test]
    fn scanning_without_any_roots_is_an_error() {
        let no_dirs = AppDirs {
            config: None,
            data: None,
            cache: None,
            runtime: None,
        };
        assert!(resolve_roots(&[], &no_dirs).is_err());

        // A config directory without a library file has no roots either.
        let dir = scratch_dir();
        let empty_config = AppDirs {
            config: Some(dir.clone()),
            data: None,
            cache: None,
            runtime: None,
        };
        assert!(resolve_roots(&[], &empty_config).is_err());

        let folder = PathBuf::from("/photos");
        assert_eq!(
            resolve_roots(std::slice::from_ref(&folder), &no_dirs).expect("explicit roots"),
            vec![folder]
        );
        fs::remove_dir_all(dir).expect("clean up");
    }

    #[test]
    fn read_only_commands_do_not_create_a_missing_index() {
        let dir = scratch_dir();
        let db = dir.join("missing").join("catalog.sqlite");
        assert!(open_existing(&db).is_err());
        assert!(!db.exists() && !db.parent().expect("parent").exists());
        fs::remove_dir_all(dir).expect("clean up");
    }

    #[test]
    fn formats_query_and_stats_as_text_and_json() {
        let dir = scratch_dir();
        let db = dir.join("catalog.sqlite");
        let mut catalog = CatalogIndex::open(&db).expect("open");
        catalog
            .upsert_photo(&PhotoRecord {
                path: PathBuf::from("/photos/a.arw"),
                copy: None,
                file_name: "a.arw".to_owned(),
                raw_stamp: FileStamp {
                    size_bytes: 10,
                    modified_unix_nanos: Some(1),
                },
                sidecar_stamp: None,
                camera_make: Some("Sony".to_owned()),
                camera_model: Some("ILCE-7M4".to_owned()),
                camera_label: Some("Sony ILCE-7M4".to_owned()),
                lens_make: None,
                lens_model: Some("FE 35mm F1.8".to_owned()),
                lens_label: Some("FE 35mm F1.8".to_owned()),
                captured_at: Some("2025-05-01 10:00:00".to_owned()),
                iso: Some(400),
                aperture: Some(2.8),
                focal_length: Some(35.0),
                exposure_time: Some(0.004),
                marks: PhotoMarks {
                    rating: 4,
                    label: Some(ColorLabel::Blue),
                    flag: PickFlag::Picked,
                },
                keywords: vec!["Street".to_owned()],
            })
            .expect("insert");

        let photos = catalog
            .query(&IndexQuery {
                min_rating: 4,
                ..IndexQuery::default()
            })
            .expect("query");
        let text = format_query_output(&photos, false).expect("text");
        assert!(text.contains("/photos/a.arw"));
        assert!(text.contains("Sony ILCE-7M4"));
        assert!(text.contains("ISO 400"));

        let json_text = format_query_output(&photos, true).expect("json");
        let parsed: Vec<IndexedPhoto> = serde_json::from_str(&json_text).expect("valid json");
        assert_eq!(parsed.len(), 1);

        let stats = catalog.stats().expect("stats");
        let stats_text = format_stats_output(&db, &stats, false).expect("stats text");
        assert!(stats_text.contains("photos: 1"));

        let _ = fs::remove_dir_all(&dir);
    }
}
