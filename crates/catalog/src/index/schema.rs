//! SQLite schema definition and version checking for the catalog index.
//!
//! The index is a rebuildable cache: whenever the schema version changes, the
//! existing tables are dropped and recreated cleanly so the next scan refills
//! them from the RAW headers and sidecars.

use rusqlite::Connection;

/// Current SQLite schema version stored in `PRAGMA user_version`.
pub const INDEX_SCHEMA_VERSION: u32 = 3;

const SCHEMA_SQL: &str = r"
CREATE TABLE IF NOT EXISTS photos (
    path TEXT NOT NULL,
    -- 0 for the original photo, >= 2 for a virtual copy.
    copy INTEGER NOT NULL DEFAULT 0,
    file_name TEXT NOT NULL,
    -- Unicode-lowercased file name, path, camera and lens, for free-text search
    -- (SQLite's own LOWER and LIKE fold ASCII only).
    search_text TEXT NOT NULL DEFAULT '',
    size_bytes INTEGER NOT NULL,
    modified_unix_nanos INTEGER,
    sidecar_size_bytes INTEGER,
    sidecar_modified_unix_nanos INTEGER,
    camera_make TEXT,
    camera_model TEXT,
    camera_label TEXT,
    lens_make TEXT,
    lens_model TEXT,
    lens_label TEXT,
    captured_at TEXT,
    iso INTEGER,
    aperture REAL,
    focal_length REAL,
    exposure_time REAL,
    rating INTEGER NOT NULL DEFAULT 0,
    color_label TEXT,
    pick_flag TEXT NOT NULL DEFAULT 'unflagged',
    PRIMARY KEY (path, copy)
);

CREATE TABLE IF NOT EXISTS photo_keywords (
    photo_path TEXT NOT NULL,
    photo_copy INTEGER NOT NULL DEFAULT 0,
    keyword TEXT NOT NULL,
    keyword_lower TEXT NOT NULL,
    PRIMARY KEY (photo_path, photo_copy, keyword_lower),
    FOREIGN KEY (photo_path, photo_copy) REFERENCES photos(path, copy) ON DELETE CASCADE
);

CREATE INDEX IF NOT EXISTS idx_photos_captured_at ON photos(captured_at);
CREATE INDEX IF NOT EXISTS idx_photos_camera_label ON photos(camera_label COLLATE NOCASE);
CREATE INDEX IF NOT EXISTS idx_photos_lens_label ON photos(lens_label COLLATE NOCASE);
CREATE INDEX IF NOT EXISTS idx_photos_iso ON photos(iso);
CREATE INDEX IF NOT EXISTS idx_photos_aperture ON photos(aperture);
CREATE INDEX IF NOT EXISTS idx_photos_focal_length ON photos(focal_length);
CREATE INDEX IF NOT EXISTS idx_photos_rating ON photos(rating);
CREATE INDEX IF NOT EXISTS idx_photos_color_label ON photos(color_label);
CREATE INDEX IF NOT EXISTS idx_photos_pick_flag ON photos(pick_flag);
CREATE INDEX IF NOT EXISTS idx_photo_keywords_lower ON photo_keywords(keyword_lower);
";

const DROP_ALL_SQL: &str = r"
DROP TABLE IF EXISTS photo_keywords;
DROP TABLE IF EXISTS photos;
";

/// Configure connection pragmas and ensure the schema matches
/// [`INDEX_SCHEMA_VERSION`]. Returns `true` when the database was newly created
/// or reset due to a schema change and should be rebuilt by scanning.
pub(crate) fn initialize(conn: &Connection, file_backed: bool) -> rusqlite::Result<bool> {
    conn.execute_batch(if file_backed {
        "PRAGMA foreign_keys = ON;
         PRAGMA journal_mode = WAL;
         PRAGMA synchronous = NORMAL;
         PRAGMA busy_timeout = 5000;"
    } else {
        "PRAGMA foreign_keys = ON;
         PRAGMA busy_timeout = 5000;"
    })?;

    let stored_version: u32 = conn.query_row("PRAGMA user_version", [], |row| row.get(0))?;
    let photos_exists: bool = conn.query_row(
        "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE type = 'table' AND name = 'photos')",
        [],
        |row| row.get(0),
    )?;

    if stored_version == INDEX_SCHEMA_VERSION && photos_exists {
        return Ok(false);
    }

    conn.execute_batch(DROP_ALL_SQL)?;
    conn.execute_batch(SCHEMA_SQL)?;
    conn.pragma_update(None, "user_version", INDEX_SCHEMA_VERSION)?;
    Ok(true)
}
