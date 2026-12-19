//! Tolerant sidecar reader for the catalog index.
//!
//! Sidecars remain the source of truth for marks and descriptive metadata.
//! The index reads only those fields, skipping recipe deserialization, and
//! tracks the sidecar's size and modification time so unchanged sidecars are
//! skipped on incremental scans.

use std::collections::HashSet;
use std::ffi::OsString;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::time::UNIX_EPOCH;

use serde::Deserialize;
use tracing::warn;

use crate::marks::PhotoMarks;

const SIDECAR_SUFFIX: &str = ".rohdit";
const SIDECAR_FORMAT_VERSION: u32 = 1;

/// Portable file identity stored in SQLite to detect changed files.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FileStamp {
    pub size_bytes: i64,
    pub modified_unix_nanos: Option<i64>,
}

/// Marks, keywords, and sidecar file stamp extracted for one RAW file.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SidecarIndexData {
    pub marks: PhotoMarks,
    pub keywords: Vec<String>,
    pub stamp: Option<FileStamp>,
}

#[derive(Debug, Deserialize)]
struct SidecarIndexPart {
    format_version: u32,
    #[serde(default)]
    marks: PhotoMarks,
    /// Top-level keywords, if stored directly on the sidecar object.
    #[serde(default)]
    keywords: Vec<String>,
    /// Nested descriptive metadata (matching issue #448), if present.
    #[serde(default)]
    metadata: Option<SidecarMetadataPart>,
}

#[derive(Debug, Deserialize)]
struct SidecarMetadataPart {
    #[serde(default)]
    keywords: Vec<String>,
}

/// Derive the `.rohdit` sidecar path beside `source`.
pub fn sidecar_path_for(source: &Path) -> Option<PathBuf> {
    let file_name = source.file_name()?;
    let mut sidecar_name = OsString::from(file_name);
    sidecar_name.push(SIDECAR_SUFFIX);
    Some(
        source
            .parent()
            .unwrap_or_else(|| Path::new("."))
            .join(sidecar_name),
    )
}

/// Read the size and modification time of the sidecar beside `source`, without
/// reading its contents. Returns `None` when the sidecar does not exist.
pub fn stat_sidecar(source: &Path) -> Option<FileStamp> {
    let path = sidecar_path_for(source)?;
    let metadata = fs::metadata(path).ok()?;
    if !metadata.is_file() {
        return None;
    }
    Some(file_stamp_from_metadata(&metadata))
}

/// Convert [`fs::Metadata`] into a [`FileStamp`].
pub(crate) fn file_stamp_from_metadata(metadata: &fs::Metadata) -> FileStamp {
    let size_bytes = i64::try_from(metadata.len()).unwrap_or(i64::MAX);
    let modified_unix_nanos = metadata
        .modified()
        .ok()
        .and_then(|modified| modified.duration_since(UNIX_EPOCH).ok())
        .and_then(|duration| i64::try_from(duration.as_nanos()).ok());
    FileStamp {
        size_bytes,
        modified_unix_nanos,
    }
}

/// Convert a [`rohditor_raw::SourceIdentity`] into a [`FileStamp`].
pub(crate) fn file_stamp_from_identity(identity: rohditor_raw::SourceIdentity) -> FileStamp {
    FileStamp {
        size_bytes: i64::try_from(identity.size_bytes).unwrap_or(i64::MAX),
        modified_unix_nanos: identity
            .modified_unix_nanos
            .and_then(|nanos| i64::try_from(nanos).ok()),
    }
}

/// Read marks and keywords from the sidecar beside `source`.
///
/// Missing, unreadable, or corrupt sidecars degrade to default unmarked values
/// so one bad sidecar never aborts a library scan.
pub fn read_sidecar_index_data(source: &Path) -> SidecarIndexData {
    let Some(path) = sidecar_path_for(source) else {
        return SidecarIndexData::default();
    };
    let metadata = match fs::metadata(&path) {
        Ok(metadata) if metadata.is_file() => metadata,
        Ok(_) => return SidecarIndexData::default(),
        Err(error) if error.kind() == io::ErrorKind::NotFound => {
            return SidecarIndexData::default();
        }
        Err(error) => {
            warn!(%error, path = %path.display(), "could not inspect sidecar for index");
            return SidecarIndexData::default();
        }
    };
    let stamp = Some(file_stamp_from_metadata(&metadata));
    let bytes = match fs::read(&path) {
        Ok(bytes) => bytes,
        Err(error) => {
            warn!(%error, path = %path.display(), "could not read sidecar for index");
            return SidecarIndexData {
                stamp,
                ..SidecarIndexData::default()
            };
        }
    };
    let part = match serde_json::from_slice::<SidecarIndexPart>(&bytes) {
        Ok(part) => part,
        Err(error) => {
            warn!(%error, path = %path.display(), "could not parse sidecar for index");
            return SidecarIndexData {
                stamp,
                ..SidecarIndexData::default()
            };
        }
    };
    if part.format_version != SIDECAR_FORMAT_VERSION {
        warn!(
            version = part.format_version,
            path = %path.display(),
            "sidecar uses unsupported format version for index"
        );
        return SidecarIndexData {
            stamp,
            ..SidecarIndexData::default()
        };
    }
    let marks = if part.marks.is_valid() {
        part.marks
    } else {
        warn!(path = %path.display(), "ignoring invalid rating in sidecar for index");
        PhotoMarks::default()
    };
    let mut raw_keywords = part.keywords;
    if let Some(meta) = part.metadata {
        raw_keywords.extend(meta.keywords);
    }
    let keywords = normalize_keywords(&raw_keywords);
    SidecarIndexData {
        marks,
        keywords,
        stamp,
    }
}

/// Trim whitespace, drop blanks, and deduplicate keywords case-insensitively
/// while preserving the first occurrence's casing.
pub fn normalize_keywords(keywords: &[String]) -> Vec<String> {
    let mut seen = HashSet::new();
    let mut normalized = Vec::new();
    for keyword in keywords {
        let trimmed = keyword.trim();
        if trimmed.is_empty() {
            continue;
        }
        let lower = trimmed.to_lowercase();
        if seen.insert(lower) {
            normalized.push(trimmed.to_owned());
        }
    }
    normalized
}
