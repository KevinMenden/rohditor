//! SQLite-backed catalog index for fast cross-folder search and smart collections.

use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};

use rohditor_raw::{RawDecoder, RawFileInfo};
use rusqlite::{Connection, ErrorCode, Transaction, params, params_from_iter};
use serde::{Deserialize, Serialize};
use thiserror::Error;
use tracing::warn;

use super::query::{IndexQuery, build_query_sql, normalize_date};
use super::scan::walk_supported_files;
use super::schema::{self, INDEX_SCHEMA_VERSION};
use super::sidecar::{
    FileStamp, file_stamp_from_identity, read_sidecar_index_data_for, stat_sidecar_for,
};
use crate::scanner::{CatalogEntry, ScanError, scan_folder};
use rohditor_sidecar::marks::{ColorLabel, PhotoMarks, PickFlag};
use rohditor_sidecar::photo_metadata::normalize_keywords;
use rohditor_sidecar::{MIN_COPY_NUMBER, PhotoId};

/// Number of writes grouped into one SQLite transaction during a scan.
const WRITE_BATCH_SIZE: usize = 256;

/// Number of photo paths bound into one `IN (...)` keyword lookup.
const KEYWORD_LOOKUP_CHUNK: usize = 500;

/// Errors returned while opening, updating, or querying the catalog index.
#[derive(Debug, Error)]
pub enum IndexError {
    #[error("could not prepare index directory {path}: {source}")]
    CreateDir {
        path: PathBuf,
        #[source]
        source: std::io::Error,
    },

    #[error("catalog index database error: {0}")]
    Sqlite(#[from] rusqlite::Error),

    #[error("could not scan library folder: {0}")]
    Scan(#[from] ScanError),

    /// The scan was stopped through its cancellation flag. Rows written so far
    /// are kept; the next scan picks up where this one left off.
    #[error("the index scan was cancelled")]
    Cancelled,
}

/// Complete record for one photo (or **Virtual copy**) written to the index.
#[derive(Debug, Clone, PartialEq)]
pub struct PhotoRecord {
    pub path: PathBuf,
    pub copy: Option<u32>,
    pub file_name: String,
    pub raw_stamp: FileStamp,
    pub sidecar_stamp: Option<FileStamp>,
    pub camera_make: Option<String>,
    pub camera_model: Option<String>,
    pub camera_label: Option<String>,
    pub lens_make: Option<String>,
    pub lens_model: Option<String>,
    pub lens_label: Option<String>,
    pub captured_at: Option<String>,
    pub iso: Option<u32>,
    pub aperture: Option<f64>,
    pub focal_length: Option<f64>,
    pub exposure_time: Option<f64>,
    pub marks: PhotoMarks,
    pub keywords: Vec<String>,
}

impl PhotoRecord {
    /// Build an index record from a discovered file, its probed RAW header,
    /// and its sidecar data.
    #[must_use]
    pub fn from_probe(
        entry: &CatalogEntry,
        info: &RawFileInfo,
        marks: PhotoMarks,
        keywords: Vec<String>,
        sidecar_stamp: Option<FileStamp>,
    ) -> Self {
        let camera_label = non_empty(info.camera_label());
        let camera_make = non_empty(info.clean_make.trim().to_owned())
            .or_else(|| non_empty(info.make.trim().to_owned()));
        let camera_model = non_empty(info.clean_model.trim().to_owned())
            .or_else(|| non_empty(info.model.trim().to_owned()));
        let lens_make = info
            .capture
            .lens_make
            .as_deref()
            .and_then(|s| non_empty(s.trim().to_owned()));
        let lens_model = info
            .capture
            .lens_model
            .as_deref()
            .and_then(|s| non_empty(s.trim().to_owned()));
        let lens_label = info
            .capture
            .lens_label()
            .and_then(|s| non_empty(s.trim().to_owned()));
        let captured_at = info
            .capture
            .captured_at_label()
            .map(|date| normalize_date(&date));
        let aperture = info
            .capture
            .aperture
            .and_then(|value| value.as_f64())
            .filter(|value| *value > 0.0 && value.is_finite());
        let focal_length = info
            .capture
            .focal_length
            .and_then(|value| value.as_f64())
            .filter(|value| *value > 0.0 && value.is_finite());
        let exposure_time = info
            .capture
            .exposure_time
            .and_then(|value| value.as_f64())
            .filter(|value| *value > 0.0 && value.is_finite());
        let iso = info.capture.iso.filter(|iso| *iso > 0);

        Self {
            path: entry.path().to_path_buf(),
            copy: entry.copy(),
            file_name: entry.file_name().to_owned(),
            raw_stamp: file_stamp_from_identity(entry.source_identity()),
            sidecar_stamp,
            camera_make,
            camera_model,
            camera_label,
            lens_make,
            lens_model,
            lens_label,
            captured_at,
            iso,
            aperture,
            focal_length,
            exposure_time,
            marks,
            keywords: normalize_keywords(&keywords),
        }
    }

    /// Identity of this photo or virtual copy.
    #[must_use]
    pub fn id(&self) -> PhotoId {
        PhotoId {
            path: self.path.clone(),
            copy: self.copy,
        }
    }
}

/// One photo (or **Virtual copy**) returned by a catalog index query.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct IndexedPhoto {
    pub path: PathBuf,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub copy: Option<u32>,
    pub file_name: String,
    pub camera_label: Option<String>,
    pub lens_label: Option<String>,
    pub captured_at: Option<String>,
    pub iso: Option<u32>,
    pub aperture: Option<f64>,
    pub focal_length: Option<f64>,
    pub exposure_time: Option<f64>,
    pub marks: PhotoMarks,
    pub keywords: Vec<String>,
}

impl IndexedPhoto {
    /// Identity of this photo or virtual copy.
    #[must_use]
    pub fn id(&self) -> PhotoId {
        PhotoId {
            path: self.path.clone(),
            copy: self.copy,
        }
    }
}

/// Distinct filter values present in the index, for populating search controls.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct IndexFacets {
    pub cameras: Vec<String>,
    pub lenses: Vec<String>,
    pub keywords: Vec<String>,
}

/// Summary statistics about the catalog index database.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct IndexStats {
    pub photo_count: usize,
    pub camera_count: usize,
    pub lens_count: usize,
    pub keyword_count: usize,
    pub schema_version: u32,
    pub database_bytes: Option<u64>,
}

/// Progress reported during an index scan or rebuild.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ScanProgress {
    pub scanned: usize,
    pub total: usize,
}

/// Counts of what a scan or rebuild changed in the index.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ScanReport {
    pub added: usize,
    pub updated: usize,
    pub unchanged: usize,
    pub removed: usize,
    pub failed: usize,
}

impl ScanReport {
    /// Whether the scan modified any row in the index.
    #[must_use]
    pub const fn changed(&self) -> bool {
        self.added > 0 || self.updated > 0 || self.removed > 0
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct StoredStamps {
    raw: FileStamp,
    sidecar: Option<FileStamp>,
}

enum PendingWrite {
    Full(Box<PhotoRecord>),
    Sidecar {
        path: String,
        copy: i64,
        stamp: Option<FileStamp>,
        marks: PhotoMarks,
        keywords: Vec<String>,
    },
}

/// SQLite-backed search index for a Rohditor library.
pub struct CatalogIndex {
    conn: Connection,
    db_path: Option<PathBuf>,
    needs_rebuild: bool,
}

impl CatalogIndex {
    /// Open or create the SQLite catalog index at `path`.
    ///
    /// If the database file is corrupt or has an incompatible schema version,
    /// it is recreated cleanly and [`Self::needs_rebuild`] returns `true`.
    pub fn open(path: impl AsRef<Path>) -> Result<Self, IndexError> {
        let path = path.as_ref();
        if let Some(parent) = path.parent()
            && !parent.as_os_str().is_empty()
        {
            fs::create_dir_all(parent).map_err(|source| IndexError::CreateDir {
                path: parent.to_path_buf(),
                source,
            })?;
        }

        match open_and_initialize(path) {
            Ok((conn, needs_rebuild)) => Ok(Self {
                conn,
                db_path: Some(path.to_path_buf()),
                needs_rebuild,
            }),
            Err(error) if is_corrupt_sqlite_error(&error) => {
                warn!(
                    %error,
                    path = %path.display(),
                    "catalog index database is corrupt; recreating it from scratch"
                );
                remove_database_files(path);
                let (conn, _) = open_and_initialize(path)?;
                Ok(Self {
                    conn,
                    db_path: Some(path.to_path_buf()),
                    needs_rebuild: true,
                })
            }
            Err(error) => Err(IndexError::Sqlite(error)),
        }
    }

    /// Open a temporary in-memory index (for tests and benchmarks).
    pub fn open_in_memory() -> Result<Self, IndexError> {
        let conn = Connection::open_in_memory()?;
        let needs_rebuild = schema::initialize(&conn, false)?;
        Ok(Self {
            conn,
            db_path: None,
            needs_rebuild,
        })
    }

    /// `true` when the database was just created, recreated after corruption,
    /// or reset for a schema change and should be filled by a scan.
    #[must_use]
    pub const fn needs_rebuild(&self) -> bool {
        self.needs_rebuild
    }

    /// Re-probe and re-index every supported RAW file below `roots`, ignoring
    /// the stored file stamps.
    ///
    /// Rows are replaced in place rather than cleared first, so a cancelled
    /// rebuild leaves the previous index (partly refreshed) instead of an empty
    /// one. Rows for files that no longer exist are removed at the end, as in
    /// [`Self::scan_roots`]. Set `cancel` to stop early with
    /// [`IndexError::Cancelled`].
    pub fn rebuild(
        &mut self,
        roots: &[PathBuf],
        decoder: &dyn RawDecoder,
        cancel: &AtomicBool,
        on_progress: &mut dyn FnMut(ScanProgress),
    ) -> Result<ScanReport, IndexError> {
        self.scan_roots_inner(roots, decoder, cancel, true, on_progress)
    }

    /// Incrementally index every supported RAW file below `roots`.
    ///
    /// Unchanged files (same RAW and sidecar size and mtime) are skipped
    /// without opening the RAW or sidecar. Roots that are currently missing
    /// (for example on an unplugged drive) keep their indexed rows until they
    /// return; rows outside every configured root and missing files inside
    /// mounted roots are removed. Set `cancel` to stop early with
    /// [`IndexError::Cancelled`]; rows written so far are kept.
    pub fn scan_roots(
        &mut self,
        roots: &[PathBuf],
        decoder: &dyn RawDecoder,
        cancel: &AtomicBool,
        on_progress: &mut dyn FnMut(ScanProgress),
    ) -> Result<ScanReport, IndexError> {
        self.scan_roots_inner(roots, decoder, cancel, false, on_progress)
    }

    /// Shared body of [`Self::scan_roots`] and [`Self::rebuild`]. With
    /// `force_reindex`, every discovered file is re-probed as if it were new.
    fn scan_roots_inner(
        &mut self,
        roots: &[PathBuf],
        decoder: &dyn RawDecoder,
        cancel: &AtomicBool,
        force_reindex: bool,
        on_progress: &mut dyn FnMut(ScanProgress),
    ) -> Result<ScanReport, IndexError> {
        let existing = load_existing_stamps(&self.conn)?;
        let mut mounted_roots = Vec::new();
        // Subfolders that could not be read this time: their rows are kept.
        let mut unreadable_dirs: Vec<PathBuf> = Vec::new();
        let mut discovered = Vec::new();
        let mut seen_keys = HashSet::new();

        for root in roots {
            let walked = walk_supported_files(root, cancel);
            // A cancelled walk returns a partial listing that must not be used.
            if cancel.load(Ordering::Relaxed) {
                return Err(IndexError::Cancelled);
            }
            match walked {
                Ok(walk) => {
                    mounted_roots.push(root.clone());
                    unreadable_dirs.extend(walk.unreadable_dirs);
                    for entry in walk.entries {
                        let Some(path_str) = entry.path().to_str() else {
                            warn!(
                                path = %entry.path().display(),
                                "skipping non-UTF-8 path during index scan"
                            );
                            continue;
                        };
                        if seen_keys.insert((path_str.to_owned(), copy_column(entry.copy()))) {
                            discovered.push(entry);
                        }
                    }
                }
                Err(ScanError::NotFound { .. }) => {
                    // Offline/unmounted root: preserve its indexed rows until it returns.
                }
                Err(error) => {
                    warn!(
                        %error,
                        root = %root.display(),
                        "skipping unreadable library root during index scan"
                    );
                }
            }
        }

        let mut report = self.index_entries(
            &discovered,
            &existing,
            decoder,
            force_reindex,
            cancel,
            on_progress,
        )?;

        let to_remove: Vec<(String, i64)> = existing
            .keys()
            .filter(|key| {
                if seen_keys.contains(*key) {
                    return false;
                }
                let path = Path::new(key.0.as_str());
                if unreadable_dirs.iter().any(|dir| path.starts_with(dir)) {
                    return false;
                }
                // The most specific root containing the path decides, so an offline root
                // nested inside a mounted one keeps its rows. Outside every root: remove.
                let owner = roots
                    .iter()
                    .filter(|root| path.starts_with(root))
                    .max_by_key(|root| root.components().count());
                owner.is_none_or(|root| mounted_roots.contains(root))
            })
            .cloned()
            .collect();

        if !to_remove.is_empty() {
            report.removed = self.delete_keys(&to_remove)?;
        }
        self.needs_rebuild = false;
        Ok(report)
    }

    /// Incrementally scan the direct supported RAW files of one `folder`.
    ///
    /// Adds or updates files in `folder` and removes rows directly inside
    /// `folder` that no longer exist on disk. Subfolders and other folders are
    /// untouched.
    pub fn scan_folder(
        &mut self,
        folder: &Path,
        decoder: &dyn RawDecoder,
    ) -> Result<ScanReport, IndexError> {
        let entries = scan_folder(folder)?;
        let existing = load_existing_stamps(&self.conn)?;
        let mut seen = HashSet::with_capacity(entries.len());
        let mut utf8_entries = Vec::with_capacity(entries.len());
        for entry in entries {
            if let Some(path_str) = entry.path().to_str() {
                seen.insert((path_str.to_owned(), copy_column(entry.copy())));
                utf8_entries.push(entry);
            }
        }

        let mut noop = |_| {};
        let never_cancelled = AtomicBool::new(false);
        let mut report = self.index_entries(
            &utf8_entries,
            &existing,
            decoder,
            false,
            &never_cancelled,
            &mut noop,
        )?;

        let to_remove: Vec<(String, i64)> = existing
            .keys()
            .filter(|key| {
                !seen.contains(*key) && Path::new(key.0.as_str()).parent() == Some(folder)
            })
            .cloned()
            .collect();

        if !to_remove.is_empty() {
            report.removed = self.delete_keys(&to_remove)?;
        }
        Ok(report)
    }

    /// Insert or update one photo record.
    pub fn upsert_photo(&mut self, record: &PhotoRecord) -> Result<(), IndexError> {
        let tx = self.conn.transaction()?;
        upsert_photo_tx(&tx, record)?;
        tx.commit()?;
        Ok(())
    }

    /// Insert or update a batch of photo records in one SQLite transaction.
    pub fn upsert_photos_batch(&mut self, records: &[PhotoRecord]) -> Result<(), IndexError> {
        let tx = self.conn.transaction()?;
        for record in records {
            upsert_photo_tx(&tx, record)?;
        }
        tx.commit()?;
        Ok(())
    }

    /// Update the marks, keywords, and sidecar stamp of an already-indexed
    /// photo after the editor writes its sidecar. Returns `true` if a row was
    /// updated.
    pub fn update_photo_sidecar(
        &mut self,
        path: &Path,
        marks: PhotoMarks,
        keywords: &[String],
    ) -> Result<bool, IndexError> {
        self.update_photo_sidecar_for(&PhotoId::original(path), marks, keywords)
    }

    /// Update the marks, keywords, and sidecar stamp of an already-indexed
    /// photo or **Virtual copy**. Returns `true` if a row was updated.
    pub fn update_photo_sidecar_for(
        &mut self,
        id: &PhotoId,
        marks: PhotoMarks,
        keywords: &[String],
    ) -> Result<bool, IndexError> {
        let Some(path_str) = id.path().to_str() else {
            return Ok(false);
        };
        let stamp = stat_sidecar_for(id);
        let normalized = normalize_keywords(keywords);
        let tx = self.conn.transaction()?;
        let updated = update_sidecar_tx(
            &tx,
            path_str,
            copy_column(id.copy()),
            stamp,
            marks,
            &normalized,
        )?;
        tx.commit()?;
        Ok(updated)
    }

    /// Re-read the `.rohdit` sidecar on disk for one already-indexed photo and
    /// update its row. Returns `true` if a row was updated.
    pub fn refresh_photo_sidecar(&mut self, path: &Path) -> Result<bool, IndexError> {
        self.refresh_photo_sidecar_for(&PhotoId::original(path))
    }

    /// Re-read the `.rohdit` sidecar on disk for one already-indexed photo or
    /// **Virtual copy** and update its row. Returns `true` if a row was updated.
    pub fn refresh_photo_sidecar_for(&mut self, id: &PhotoId) -> Result<bool, IndexError> {
        let Some(path_str) = id.path().to_str() else {
            return Ok(false);
        };
        let sidecar = read_sidecar_index_data_for(id);
        let tx = self.conn.transaction()?;
        let updated = update_sidecar_tx(
            &tx,
            path_str,
            copy_column(id.copy()),
            sidecar.stamp,
            sidecar.marks,
            &sidecar.keywords,
        )?;
        tx.commit()?;
        Ok(updated)
    }

    /// Query indexed photos matching `query`, ordered by capture date
    /// (newest first, undated last), filename, and copy number.
    pub fn query(&self, query: &IndexQuery) -> Result<Vec<IndexedPhoto>, IndexError> {
        let (sql, params) = build_query_sql(query);
        let mut stmt = self.conn.prepare(&sql)?;
        let mut photos = stmt
            .query_map(params_from_iter(params), row_to_indexed_photo)?
            .collect::<rusqlite::Result<Vec<_>>>()?;

        // Fetch keywords only for the matched photos, not the whole table.
        let paths: Vec<&str> = photos.iter().filter_map(|p| p.path.to_str()).collect();
        let mut kw_map = load_keywords_for_paths(&self.conn, &paths)?;
        if !kw_map.is_empty() {
            for photo in &mut photos {
                if let Some(path_str) = photo.path.to_str()
                    && let Some(keywords) =
                        kw_map.remove(&(path_str.to_owned(), copy_column(photo.copy)))
                {
                    photo.keywords = keywords;
                }
            }
        }

        Ok(photos)
    }

    /// Return distinct camera labels, lens labels, and keywords present in the
    /// index for populating filter menus.
    pub fn facets(&self) -> Result<IndexFacets, IndexError> {
        let cameras = distinct_strings(
            &self.conn,
            "SELECT DISTINCT camera_label FROM photos \
             WHERE camera_label IS NOT NULL AND camera_label != '' \
             ORDER BY camera_label COLLATE NOCASE",
        )?;
        let lenses = distinct_strings(
            &self.conn,
            "SELECT DISTINCT lens_label FROM photos \
             WHERE lens_label IS NOT NULL AND lens_label != '' \
             ORDER BY lens_label COLLATE NOCASE",
        )?;
        let keywords = distinct_strings(
            &self.conn,
            "SELECT MIN(keyword) FROM photo_keywords \
             GROUP BY keyword_lower \
             ORDER BY keyword_lower",
        )?;
        Ok(IndexFacets {
            cameras,
            lenses,
            keywords,
        })
    }

    /// Return summary counts and database file size.
    pub fn stats(&self) -> Result<IndexStats, IndexError> {
        let photo_count: i64 = self
            .conn
            .query_row("SELECT COUNT(*) FROM photos", [], |row| row.get(0))?;
        let camera_count: i64 = self.conn.query_row(
            "SELECT COUNT(DISTINCT LOWER(camera_label)) FROM photos \
             WHERE camera_label IS NOT NULL AND camera_label != ''",
            [],
            |row| row.get(0),
        )?;
        let lens_count: i64 = self.conn.query_row(
            "SELECT COUNT(DISTINCT LOWER(lens_label)) FROM photos \
             WHERE lens_label IS NOT NULL AND lens_label != ''",
            [],
            |row| row.get(0),
        )?;
        let keyword_count: i64 = self.conn.query_row(
            "SELECT COUNT(DISTINCT keyword_lower) FROM photo_keywords",
            [],
            |row| row.get(0),
        )?;
        let database_bytes = self
            .db_path
            .as_deref()
            .and_then(|path| fs::metadata(path).ok())
            .map(|meta| meta.len());

        Ok(IndexStats {
            photo_count: usize::try_from(photo_count).unwrap_or(0),
            camera_count: usize::try_from(camera_count).unwrap_or(0),
            lens_count: usize::try_from(lens_count).unwrap_or(0),
            keyword_count: usize::try_from(keyword_count).unwrap_or(0),
            schema_version: INDEX_SCHEMA_VERSION,
            database_bytes,
        })
    }

    fn index_entries(
        &mut self,
        entries: &[CatalogEntry],
        existing: &HashMap<(String, i64), StoredStamps>,
        decoder: &dyn RawDecoder,
        force_reindex: bool,
        cancel: &AtomicBool,
        on_progress: &mut dyn FnMut(ScanProgress),
    ) -> Result<ScanReport, IndexError> {
        let total = entries.len();
        let mut report = ScanReport::default();
        let mut pending: Vec<PendingWrite> = Vec::with_capacity(WRITE_BATCH_SIZE);

        for (index, entry) in entries.iter().enumerate() {
            if cancel.load(Ordering::Relaxed) {
                // Keep the work done so far; the next scan skips those files.
                self.flush_writes(&mut pending)?;
                return Err(IndexError::Cancelled);
            }
            let Some(path_str) = entry.path().to_str() else {
                continue;
            };
            let id = entry.id();
            let copy = copy_column(entry.copy());
            let raw_stamp = file_stamp_from_identity(entry.source_identity());
            let sidecar_stamp = stat_sidecar_for(&id);

            // `existing` classifies a write as added or updated; with `force_reindex` the
            // stamps are ignored so that every file is probed again.
            let key = (path_str.to_owned(), copy);
            let stored_row = existing.get(&key);
            let skippable = if force_reindex { None } else { stored_row };
            match skippable {
                Some(stored) if stored.raw == raw_stamp && stored.sidecar == sidecar_stamp => {
                    report.unchanged += 1;
                }
                Some(stored) if stored.raw == raw_stamp => {
                    let sidecar = read_sidecar_index_data_for(&id);
                    pending.push(PendingWrite::Sidecar {
                        path: path_str.to_owned(),
                        copy,
                        stamp: sidecar.stamp,
                        marks: sidecar.marks,
                        keywords: sidecar.keywords,
                    });
                    report.updated += 1;
                }
                _ => match decoder.probe(entry.path()) {
                    Ok(info) => {
                        let sidecar = read_sidecar_index_data_for(&id);
                        let record = PhotoRecord::from_probe(
                            entry,
                            &info,
                            sidecar.marks,
                            sidecar.keywords,
                            sidecar.stamp,
                        );
                        pending.push(PendingWrite::Full(Box::new(record)));
                        if stored_row.is_some() {
                            report.updated += 1;
                        } else {
                            report.added += 1;
                        }
                    }
                    Err(error) => {
                        warn!(
                            %error,
                            path = %entry.path().display(),
                            "skipping RAW file that failed header probe during index scan"
                        );
                        report.failed += 1;
                    }
                },
            }

            if pending.len() >= WRITE_BATCH_SIZE {
                self.flush_writes(&mut pending)?;
            }
            if (index + 1) % 64 == 0 || index + 1 == total {
                on_progress(ScanProgress {
                    scanned: index + 1,
                    total,
                });
            }
        }

        if !pending.is_empty() {
            self.flush_writes(&mut pending)?;
        }
        Ok(report)
    }

    fn flush_writes(&mut self, pending: &mut Vec<PendingWrite>) -> Result<(), IndexError> {
        let tx = self.conn.transaction()?;
        for write in pending.drain(..) {
            match write {
                PendingWrite::Full(record) => upsert_photo_tx(&tx, &record)?,
                PendingWrite::Sidecar {
                    path,
                    copy,
                    stamp,
                    marks,
                    keywords,
                } => {
                    update_sidecar_tx(&tx, &path, copy, stamp, marks, &keywords)?;
                }
            }
        }
        tx.commit()?;
        Ok(())
    }

    fn delete_keys(&mut self, keys: &[(String, i64)]) -> Result<usize, IndexError> {
        let tx = self.conn.transaction()?;
        let mut deleted = 0;
        {
            let mut stmt = tx.prepare_cached("DELETE FROM photos WHERE path = ?1 AND copy = ?2")?;
            for (path, copy) in keys {
                deleted += stmt.execute(params![path, copy])?;
            }
        }
        tx.commit()?;
        Ok(deleted)
    }
}

fn open_and_initialize(path: &Path) -> rusqlite::Result<(Connection, bool)> {
    let conn = Connection::open(path)?;
    let needs_rebuild = schema::initialize(&conn, true)?;
    Ok((conn, needs_rebuild))
}

fn is_corrupt_sqlite_error(error: &rusqlite::Error) -> bool {
    matches!(
        error.sqlite_error_code(),
        Some(ErrorCode::NotADatabase | ErrorCode::DatabaseCorrupt)
    )
}

fn remove_database_files(path: &Path) {
    let _ = fs::remove_file(path);
    let mut wal = path.as_os_str().to_os_string();
    wal.push("-wal");
    let _ = fs::remove_file(PathBuf::from(wal));
    let mut shm = path.as_os_str().to_os_string();
    shm.push("-shm");
    let _ = fs::remove_file(PathBuf::from(shm));
}

fn copy_column(copy: Option<u32>) -> i64 {
    copy.map_or(0, i64::from)
}

fn copy_from_column(value: i64) -> Option<u32> {
    u32::try_from(value).ok().filter(|&n| n >= MIN_COPY_NUMBER)
}

fn load_existing_stamps(
    conn: &Connection,
) -> rusqlite::Result<HashMap<(String, i64), StoredStamps>> {
    let mut stmt = conn.prepare(
        "SELECT path, copy, size_bytes, modified_unix_nanos, sidecar_size_bytes, sidecar_modified_unix_nanos \
         FROM photos",
    )?;
    let rows = stmt.query_map([], |row| {
        let path: String = row.get(0)?;
        let copy: i64 = row.get(1)?;
        let raw = FileStamp {
            size_bytes: row.get(2)?,
            modified_unix_nanos: row.get(3)?,
        };
        let sidecar_size: Option<i64> = row.get(4)?;
        let sidecar_mtime: Option<i64> = row.get(5)?;
        let sidecar = sidecar_size.map(|size_bytes| FileStamp {
            size_bytes,
            modified_unix_nanos: sidecar_mtime,
        });
        Ok(((path, copy), StoredStamps { raw, sidecar }))
    })?;
    let mut map = HashMap::new();
    for row in rows {
        let (key, stamps) = row?;
        map.insert(key, stamps);
    }
    Ok(map)
}

fn upsert_photo_tx(tx: &Transaction<'_>, record: &PhotoRecord) -> rusqlite::Result<()> {
    let Some(path_str) = record.path.to_str() else {
        return Ok(());
    };
    let copy = copy_column(record.copy);
    let color_label = record.marks.label.map(ColorLabel::stable_name);
    let pick_flag = record.marks.flag.stable_name();
    let sidecar_size = record.sidecar_stamp.map(|s| s.size_bytes);
    let sidecar_mtime = record.sidecar_stamp.and_then(|s| s.modified_unix_nanos);

    {
        let mut stmt = tx.prepare_cached(
            "INSERT INTO photos (
                path, copy, file_name, search_text, size_bytes, modified_unix_nanos,
                sidecar_size_bytes, sidecar_modified_unix_nanos,
                camera_make, camera_model, camera_label,
                lens_make, lens_model, lens_label,
                captured_at, iso, aperture, focal_length, exposure_time,
                rating, color_label, pick_flag
             ) VALUES (
                ?1, ?22, ?2, ?21, ?3, ?4,
                ?5, ?6,
                ?7, ?8, ?9,
                ?10, ?11, ?12,
                ?13, ?14, ?15, ?16, ?17,
                ?18, ?19, ?20
             )
             ON CONFLICT(path, copy) DO UPDATE SET
                file_name = excluded.file_name,
                search_text = excluded.search_text,
                size_bytes = excluded.size_bytes,
                modified_unix_nanos = excluded.modified_unix_nanos,
                sidecar_size_bytes = excluded.sidecar_size_bytes,
                sidecar_modified_unix_nanos = excluded.sidecar_modified_unix_nanos,
                camera_make = excluded.camera_make,
                camera_model = excluded.camera_model,
                camera_label = excluded.camera_label,
                lens_make = excluded.lens_make,
                lens_model = excluded.lens_model,
                lens_label = excluded.lens_label,
                captured_at = excluded.captured_at,
                iso = excluded.iso,
                aperture = excluded.aperture,
                focal_length = excluded.focal_length,
                exposure_time = excluded.exposure_time,
                rating = excluded.rating,
                color_label = excluded.color_label,
                pick_flag = excluded.pick_flag",
        )?;
        stmt.execute(params![
            path_str,
            record.file_name,
            record.raw_stamp.size_bytes,
            record.raw_stamp.modified_unix_nanos,
            sidecar_size,
            sidecar_mtime,
            record.camera_make,
            record.camera_model,
            record.camera_label,
            record.lens_make,
            record.lens_model,
            record.lens_label,
            record.captured_at,
            record.iso.map(i64::from),
            record.aperture,
            record.focal_length,
            record.exposure_time,
            i64::from(record.marks.rating),
            color_label,
            pick_flag,
            search_text(record, path_str),
            copy,
        ])?;
    }

    replace_keywords_tx(tx, path_str, copy, &record.keywords)
}

/// Unicode-lowercased text that free-text search matches against: file name, path,
/// camera and lens, so the query is lowercased the same way in Rust.
fn search_text(record: &PhotoRecord, path: &str) -> String {
    [
        Some(record.file_name.as_str()),
        Some(path),
        record.camera_label.as_deref(),
        record.lens_label.as_deref(),
    ]
    .into_iter()
    .flatten()
    .collect::<Vec<_>>()
    .join("\n")
    .to_lowercase()
}

fn update_sidecar_tx(
    tx: &Transaction<'_>,
    path_str: &str,
    copy: i64,
    stamp: Option<FileStamp>,
    marks: PhotoMarks,
    keywords: &[String],
) -> rusqlite::Result<bool> {
    let color_label = marks.label.map(ColorLabel::stable_name);
    let pick_flag = marks.flag.stable_name();
    let sidecar_size = stamp.map(|s| s.size_bytes);
    let sidecar_mtime = stamp.and_then(|s| s.modified_unix_nanos);

    let changed = {
        let mut stmt = tx.prepare_cached(
            "UPDATE photos
             SET sidecar_size_bytes = ?3,
                 sidecar_modified_unix_nanos = ?4,
                 rating = ?5,
                 color_label = ?6,
                 pick_flag = ?7
             WHERE path = ?1 AND copy = ?2",
        )?;
        stmt.execute(params![
            path_str,
            copy,
            sidecar_size,
            sidecar_mtime,
            i64::from(marks.rating),
            color_label,
            pick_flag,
        ])?
    };

    if changed > 0 {
        replace_keywords_tx(tx, path_str, copy, keywords)?;
        Ok(true)
    } else {
        Ok(false)
    }
}

fn replace_keywords_tx(
    tx: &Transaction<'_>,
    path_str: &str,
    copy: i64,
    keywords: &[String],
) -> rusqlite::Result<()> {
    {
        let mut del = tx.prepare_cached(
            "DELETE FROM photo_keywords WHERE photo_path = ?1 AND photo_copy = ?2",
        )?;
        del.execute(params![path_str, copy])?;
    }
    if !keywords.is_empty() {
        let mut ins = tx.prepare_cached(
            "INSERT OR IGNORE INTO photo_keywords (photo_path, photo_copy, keyword, keyword_lower) \
             VALUES (?1, ?2, ?3, ?4)",
        )?;
        for keyword in keywords {
            ins.execute(params![path_str, copy, keyword, keyword.to_lowercase()])?;
        }
    }
    Ok(())
}

fn row_to_indexed_photo(row: &rusqlite::Row<'_>) -> rusqlite::Result<IndexedPhoto> {
    let path: String = row.get(0)?;
    let file_name: String = row.get(1)?;
    let camera_label: Option<String> = row.get(6)?;
    let lens_label: Option<String> = row.get(9)?;
    let captured_at: Option<String> = row.get(10)?;
    let iso: Option<i64> = row.get(11)?;
    let aperture: Option<f64> = row.get(12)?;
    let focal_length: Option<f64> = row.get(13)?;
    let exposure_time: Option<f64> = row.get(14)?;
    let rating: i64 = row.get(15)?;
    let color_label: Option<String> = row.get(16)?;
    let pick_flag: String = row.get(17)?;
    let copy: i64 = row.get(18)?;

    Ok(IndexedPhoto {
        path: PathBuf::from(path),
        copy: copy_from_column(copy),
        file_name,
        camera_label,
        lens_label,
        captured_at,
        iso: iso.and_then(|v| u32::try_from(v).ok()),
        aperture,
        focal_length,
        exposure_time,
        marks: PhotoMarks {
            rating: u8::try_from(rating).unwrap_or(0),
            label: color_label
                .as_deref()
                .and_then(ColorLabel::from_stable_name),
            flag: PickFlag::from_stable_name(&pick_flag).unwrap_or_default(),
        },
        keywords: Vec::new(),
    })
}

/// Load the keywords of the given photos (sorted case-insensitively), in
/// chunks so the number of bound parameters stays small.
fn load_keywords_for_paths(
    conn: &Connection,
    paths: &[&str],
) -> rusqlite::Result<HashMap<(String, i64), Vec<String>>> {
    let mut map: HashMap<(String, i64), Vec<String>> = HashMap::new();
    for chunk in paths.chunks(KEYWORD_LOOKUP_CHUNK) {
        let placeholders = vec!["?"; chunk.len()].join(",");
        let mut stmt = conn.prepare(&format!(
            "SELECT photo_path, photo_copy, keyword FROM photo_keywords \
             WHERE photo_path IN ({placeholders}) ORDER BY keyword COLLATE NOCASE"
        ))?;
        let rows = stmt.query_map(params_from_iter(chunk), |row| {
            Ok((
                row.get::<_, String>(0)?,
                row.get::<_, i64>(1)?,
                row.get::<_, String>(2)?,
            ))
        })?;
        for row in rows {
            let (path, copy, keyword) = row?;
            map.entry((path, copy)).or_default().push(keyword);
        }
    }
    Ok(map)
}

fn distinct_strings(conn: &Connection, sql: &str) -> rusqlite::Result<Vec<String>> {
    let mut stmt = conn.prepare(sql)?;
    let values = stmt
        .query_map([], |row| row.get::<_, String>(0))?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    Ok(values)
}

fn non_empty(value: String) -> Option<String> {
    (!value.is_empty()).then_some(value)
}
