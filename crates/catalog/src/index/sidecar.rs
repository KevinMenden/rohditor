//! Tolerant sidecar reader for the catalog index.
//!
//! Sidecars remain the source of truth for marks and descriptive metadata.
//! The index reads only those fields, skipping recipe deserialization, and
//! tracks the sidecar's size and modification time so unchanged sidecars are
//! skipped on incremental scans.
//!
//! A photo Rohditor has no marks or keywords for yet shows those of the XMP sidecar
//! beside it (see [`crate::xmp`]), so the stamp covers that file too.

use std::collections::HashSet;
use std::ffi::OsString;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::time::UNIX_EPOCH;

use serde::Deserialize;
use tracing::warn;

use crate::marks::PhotoMarks;
use crate::xmp;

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
    /// Set once the marks were taken over from an XMP sidecar: the marks here win from then
    /// on, even when they are empty.
    #[serde(default)]
    xmp_imported: bool,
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
/// reading its contents, combined with those of its XMP sidecar. Returns `None` when
/// neither exists.
pub fn stat_sidecar(source: &Path) -> Option<FileStamp> {
    combine_stamps(stat_rohditor_sidecar(source), stat_xmp_sidecar(source))
}

fn stat_rohditor_sidecar(source: &Path) -> Option<FileStamp> {
    let path = sidecar_path_for(source)?;
    let metadata = fs::metadata(path).ok()?;
    if !metadata.is_file() {
        return None;
    }
    Some(file_stamp_from_metadata(&metadata))
}

fn stat_xmp_sidecar(source: &Path) -> Option<FileStamp> {
    let path = xmp::existing_paths(source).into_iter().next()?;
    Some(file_stamp_from_metadata(&fs::metadata(path).ok()?))
}

/// One stamp for two files: it changes when either does. The size field mixes both sizes and
/// both modification times, so a change to the older file shows even when it keeps the size.
fn combine_stamps(first: Option<FileStamp>, second: Option<FileStamp>) -> Option<FileStamp> {
    match (first, second) {
        (Some(first), Some(second)) => {
            let mix = |hash: i64, value: i64| hash.wrapping_mul(1_000_003).wrapping_add(value);
            let size_bytes = [
                first.size_bytes,
                first.modified_unix_nanos.unwrap_or(0),
                second.size_bytes,
                second.modified_unix_nanos.unwrap_or(0),
            ]
            .into_iter()
            .fold(17, mix);
            Some(FileStamp {
                size_bytes,
                modified_unix_nanos: first.modified_unix_nanos.max(second.modified_unix_nanos),
            })
        }
        (stamp, None) | (None, stamp) => stamp,
    }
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

/// Read marks and keywords from the sidecar beside `source`; what it does not have comes
/// from the XMP sidecar beside it.
///
/// Missing, unreadable, or corrupt sidecars degrade to default unmarked values
/// so one bad sidecar never aborts a library scan.
pub fn read_sidecar_index_data(source: &Path) -> SidecarIndexData {
    let (mut data, xmp_imported) = read_own_sidecar(source);
    let needs_marks = data.marks.is_unmarked() && !xmp_imported;
    let needs_keywords = data.keywords.is_empty();
    if (needs_marks || needs_keywords)
        && let Some((_, found)) = xmp::read_beside(source)
    {
        if needs_marks {
            data.marks = found.marks;
        }
        if needs_keywords {
            data.keywords = found.keywords;
        }
    }
    data.stamp = combine_stamps(data.stamp, stat_xmp_sidecar(source));
    data
}

/// The marks and keywords of the Rohditor sidecar alone, and whether its marks were taken
/// over from an XMP sidecar.
fn read_own_sidecar(source: &Path) -> (SidecarIndexData, bool) {
    let Some(path) = sidecar_path_for(source) else {
        return Default::default();
    };
    let metadata = match fs::metadata(&path) {
        Ok(metadata) if metadata.is_file() => metadata,
        Ok(_) => return Default::default(),
        Err(error) if error.kind() == io::ErrorKind::NotFound => {
            return Default::default();
        }
        Err(error) => {
            warn!(%error, path = %path.display(), "could not inspect sidecar for index");
            return Default::default();
        }
    };
    let stamp = Some(file_stamp_from_metadata(&metadata));
    let bytes = match fs::read(&path) {
        Ok(bytes) => bytes,
        Err(error) => {
            warn!(%error, path = %path.display(), "could not read sidecar for index");
            return (
                SidecarIndexData {
                    stamp,
                    ..SidecarIndexData::default()
                },
                false,
            );
        }
    };
    let part = match serde_json::from_slice::<SidecarIndexPart>(&bytes) {
        Ok(part) => part,
        Err(error) => {
            warn!(%error, path = %path.display(), "could not parse sidecar for index");
            return (
                SidecarIndexData {
                    stamp,
                    ..SidecarIndexData::default()
                },
                false,
            );
        }
    };
    if part.format_version != SIDECAR_FORMAT_VERSION {
        warn!(
            version = part.format_version,
            path = %path.display(),
            "sidecar uses unsupported format version for index"
        );
        return (
            SidecarIndexData {
                stamp,
                ..SidecarIndexData::default()
            },
            false,
        );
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
    (
        SidecarIndexData {
            marks,
            keywords,
            stamp,
        },
        part.xmp_imported,
    )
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::marks::{ColorLabel, PickFlag};

    const XMP: &str = r#"<x:xmpmeta xmlns:x="adobe:ns:meta/"><rdf:RDF xmlns:rdf="http://www.w3.org/1999/02/22-rdf-syntax-ns#">
        <rdf:Description xmlns:xmp="http://ns.adobe.com/xap/1.0/" xmlns:dc="http://purl.org/dc/elements/1.1/"
          xmp:Rating="4" xmp:Label="Green"><dc:subject><rdf:Bag><rdf:li>heron</rdf:li></rdf:Bag></dc:subject>
        </rdf:Description></rdf:RDF></x:xmpmeta>"#;

    struct TestDir(PathBuf);

    impl TestDir {
        fn new(name: &str) -> Self {
            let path = std::env::temp_dir()
                .join(format!("rohditor-sidecar-{name}-{}", std::process::id()));
            fs::create_dir_all(&path).expect("create test directory");
            Self(path)
        }
    }

    impl Drop for TestDir {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn a_photo_without_marks_shows_those_of_its_xmp_sidecar() {
        let dir = TestDir::new("xmp-only");
        let raw = dir.0.join("a.ARW");
        fs::write(dir.0.join("a.xmp"), XMP).expect("write xmp");
        let data = read_sidecar_index_data(&raw);
        assert_eq!(data.marks.rating, 4);
        assert_eq!(data.marks.label, Some(ColorLabel::Green));
        assert_eq!(data.keywords, ["heron"]);
        assert_eq!(data.stamp, stat_sidecar(&raw));
        assert!(data.stamp.is_some());
    }

    #[test]
    fn marks_in_the_rohditor_sidecar_win_over_the_xmp_sidecar() {
        let dir = TestDir::new("own-wins");
        let raw = dir.0.join("a.ARW");
        fs::write(dir.0.join("a.xmp"), XMP).expect("write xmp");
        fs::write(
            dir.0.join("a.ARW.rohdit"),
            r#"{"format_version":1,"marks":{"rating":1,"flag":"picked"}}"#,
        )
        .expect("write sidecar");
        let data = read_sidecar_index_data(&raw);
        assert_eq!(data.marks.rating, 1);
        assert_eq!(data.marks.label, None);
        assert_eq!(data.marks.flag, PickFlag::Picked);
        // It has no keywords of its own, so the XMP file's still show.
        assert_eq!(data.keywords, ["heron"]);
    }

    #[test]
    fn marks_cleared_after_an_import_stay_cleared() {
        let dir = TestDir::new("imported");
        let raw = dir.0.join("a.ARW");
        fs::write(dir.0.join("a.xmp"), XMP).expect("write xmp");
        fs::write(
            dir.0.join("a.ARW.rohdit"),
            r#"{"format_version":1,"xmp_imported":true}"#,
        )
        .expect("write sidecar");
        assert!(read_sidecar_index_data(&raw).marks.is_unmarked());
    }

    #[test]
    fn the_stamp_changes_when_only_the_xmp_sidecar_changes() {
        let dir = TestDir::new("stamp");
        let raw = dir.0.join("a.ARW");
        assert_eq!(stat_sidecar(&raw), None);
        fs::write(dir.0.join("a.xmp"), XMP).expect("write xmp");
        let before = stat_sidecar(&raw);
        fs::write(dir.0.join("a.xmp"), format!("{XMP} ")).expect("rewrite xmp");
        assert_ne!(stat_sidecar(&raw), before);
    }

    #[test]
    fn a_change_to_the_older_of_two_files_still_changes_the_stamp() {
        let stamp = |size_bytes, modified| FileStamp {
            size_bytes,
            modified_unix_nanos: Some(modified),
        };
        let newer = Some(stamp(10, 900));
        // The older file keeps its size and its time moves, but stays below the newer one's.
        assert_ne!(
            combine_stamps(Some(stamp(5, 100)), newer),
            combine_stamps(Some(stamp(5, 200)), newer)
        );
        // Sizes that trade places do not cancel out either.
        assert_ne!(
            combine_stamps(Some(stamp(5, 100)), Some(stamp(7, 900))),
            combine_stamps(Some(stamp(6, 100)), Some(stamp(6, 900)))
        );
    }
}
