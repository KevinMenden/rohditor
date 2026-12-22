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
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::time::UNIX_EPOCH;

use serde::Deserialize;
use tracing::warn;

use crate::marks::PhotoMarks;
use crate::photo_id::PhotoId;
use crate::xmp;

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
    #[serde(default)]
    metadata: SidecarMetadataPart,
}

/// The part of the sidecar's [`PhotoMetadata`](crate::photo_metadata::PhotoMetadata) that is
/// indexed.
#[derive(Debug, Default, Deserialize)]
struct SidecarMetadataPart {
    /// `None` until keywords are set in Rohditor; the XMP sidecar's show until then.
    #[serde(default)]
    keywords: Option<Vec<String>>,
}

/// Derive the `.rohdit` sidecar path beside `source`.
pub fn sidecar_path_for(source: &Path) -> Option<PathBuf> {
    PhotoId::original(source).sidecar_path()
}

/// Read the size and modification time of the sidecar beside `source`, without
/// reading its contents, combined with those of its XMP sidecar. Returns `None` when
/// neither exists.
pub fn stat_sidecar(source: &Path) -> Option<FileStamp> {
    stat_sidecar_for(&PhotoId::original(source))
}

/// Read the size and modification time of the sidecar for `id`.
///
/// XMP sidecars belong to the original photo only, so virtual copies stat only
/// their own `.copy-<n>.rohdit` file.
pub fn stat_sidecar_for(id: &PhotoId) -> Option<FileStamp> {
    let own = stat_rohditor_sidecar(id);
    if id.is_copy() {
        return own;
    }
    combine_stamps(own, stat_xmp_sidecar(id.path()))
}

fn stat_rohditor_sidecar(id: &PhotoId) -> Option<FileStamp> {
    let path = id.sidecar_path()?;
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
    read_sidecar_index_data_for(&PhotoId::original(source))
}

/// Read marks and keywords from the sidecar of `id`.
///
/// XMP sidecars belong to the original photo only, so virtual copies neither
/// read them nor include them in their stamp.
pub fn read_sidecar_index_data_for(id: &PhotoId) -> SidecarIndexData {
    let OwnSidecar {
        mut data,
        xmp_imported,
        has_keywords,
    } = read_own_sidecar(id);
    if id.is_copy() {
        return data;
    }
    let needs_marks = data.marks.is_unmarked() && !xmp_imported;
    let needs_keywords = !has_keywords;
    if (needs_marks || needs_keywords)
        && let Some((_, found)) = xmp::read_beside(id.path())
    {
        if needs_marks {
            data.marks = found.marks;
        }
        if needs_keywords {
            data.keywords = found.keywords;
        }
    }
    data.stamp = combine_stamps(data.stamp, stat_xmp_sidecar(id.path()));
    data
}

/// What the Rohditor sidecar alone holds for the index.
#[derive(Debug, Default)]
struct OwnSidecar {
    data: SidecarIndexData,
    /// Whether its marks were taken over from an XMP sidecar, so they win from then on, even
    /// when they are empty.
    xmp_imported: bool,
    /// Whether keywords were set in Rohditor, so they win over the XMP sidecar's, even when
    /// they were all taken away.
    has_keywords: bool,
}

/// Why a sidecar that exists gives the index nothing but its stamp.
#[derive(Debug)]
enum SidecarProblem {
    Unreadable(io::Error),
    Unparsable(serde_json::Error),
    UnsupportedVersion(u32),
}

impl SidecarProblem {
    fn warn(&self, path: &Path) {
        let path = path.display();
        match self {
            Self::Unreadable(error) => warn!(%error, %path, "could not read sidecar for index"),
            Self::Unparsable(error) => warn!(%error, %path, "could not parse sidecar for index"),
            Self::UnsupportedVersion(version) => warn!(
                version,
                %path,
                "sidecar uses unsupported format version for index"
            ),
        }
    }
}

/// The Rohditor sidecar of `id`. One that cannot be used keeps its stamp, so the index
/// does not read it again until it changes, and shows no marks or keywords.
fn read_own_sidecar(id: &PhotoId) -> OwnSidecar {
    let Some(path) = id.sidecar_path() else {
        return OwnSidecar::default();
    };
    let Some(metadata) = inspect_own_sidecar(&path) else {
        return OwnSidecar::default();
    };
    let stamp = Some(file_stamp_from_metadata(&metadata));
    match parse_own_sidecar(&path) {
        Ok(part) => own_sidecar_from_part(part, stamp, &path),
        Err(problem) => {
            problem.warn(&path);
            OwnSidecar {
                data: SidecarIndexData {
                    stamp,
                    ..SidecarIndexData::default()
                },
                ..OwnSidecar::default()
            }
        }
    }
}

/// The metadata of the sidecar file at `path`; `None` when there is no such file.
fn inspect_own_sidecar(path: &Path) -> Option<fs::Metadata> {
    match fs::metadata(path) {
        Ok(metadata) if metadata.is_file() => Some(metadata),
        Ok(_) => None,
        Err(error) if error.kind() == io::ErrorKind::NotFound => None,
        Err(error) => {
            warn!(%error, path = %path.display(), "could not inspect sidecar for index");
            None
        }
    }
}

fn parse_own_sidecar(path: &Path) -> Result<SidecarIndexPart, SidecarProblem> {
    let bytes = fs::read(path).map_err(SidecarProblem::Unreadable)?;
    let part =
        serde_json::from_slice::<SidecarIndexPart>(&bytes).map_err(SidecarProblem::Unparsable)?;
    if part.format_version != SIDECAR_FORMAT_VERSION {
        return Err(SidecarProblem::UnsupportedVersion(part.format_version));
    }
    Ok(part)
}

/// The marks and normalized keywords of a parsed sidecar; an invalid rating drops its marks.
fn own_sidecar_from_part(
    part: SidecarIndexPart,
    stamp: Option<FileStamp>,
    path: &Path,
) -> OwnSidecar {
    let marks = if part.marks.is_valid() {
        part.marks
    } else {
        warn!(path = %path.display(), "ignoring invalid rating in sidecar for index");
        PhotoMarks::default()
    };
    let keywords = part.metadata.keywords;
    OwnSidecar {
        data: SidecarIndexData {
            marks,
            keywords: normalize_keywords(keywords.as_deref().unwrap_or_default()),
            stamp,
        },
        xmp_imported: part.xmp_imported,
        has_keywords: keywords.is_some(),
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
    fn keywords_set_here_win_over_the_xmp_sidecar_even_when_cleared() {
        let dir = TestDir::new("own-keywords");
        let raw = dir.0.join("a.ARW");
        fs::write(dir.0.join("a.xmp"), XMP).expect("write xmp");
        let keywords = |own: &str| {
            fs::write(
                dir.0.join("a.ARW.rohdit"),
                format!(r#"{{"format_version":1,"metadata":{own}}}"#),
            )
            .expect("write sidecar");
            read_sidecar_index_data(&raw).keywords
        };
        assert_eq!(keywords(r#"{"keywords":["egret"]}"#), ["egret"]);
        assert!(keywords(r#"{"keywords":[]}"#).is_empty());
        assert_eq!(keywords(r#"{"title":"Dawn"}"#), ["heron"]);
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

    /// A sidecar the index cannot use keeps its stamp (so it is not read again until it
    /// changes) and gives no marks or keywords.
    fn assert_stamp_only(name: &str, contents: &str) {
        let dir = TestDir::new(name);
        let raw = dir.0.join("a.ARW");
        let sidecar = dir.0.join("a.ARW.rohdit");
        fs::write(&sidecar, contents).expect("write sidecar");
        let own = read_own_sidecar(&PhotoId::original(&raw));
        assert_eq!(own.data.marks, PhotoMarks::default());
        assert!(own.data.keywords.is_empty());
        assert!(!own.xmp_imported);
        let stamp = file_stamp_from_metadata(&fs::metadata(&sidecar).expect("stat sidecar"));
        assert_eq!(own.data.stamp, Some(stamp));
    }

    #[test]
    fn an_unparsable_sidecar_keeps_only_its_stamp() {
        assert_stamp_only("unparsable", "{ not json");
    }

    #[test]
    fn a_sidecar_of_another_format_version_keeps_only_its_stamp() {
        assert_stamp_only(
            "version",
            r#"{"format_version":99,"marks":{"rating":3},"metadata":{"keywords":["heron"]}}"#,
        );
    }

    /// Reading fails on a directory although it can be inspected; `inspect_own_sidecar` skips
    /// directories, so `parse_own_sidecar` is checked on its own.
    #[test]
    fn an_unreadable_sidecar_is_a_read_problem() {
        let dir = TestDir::new("unreadable");
        assert!(matches!(
            parse_own_sidecar(&dir.0),
            Err(SidecarProblem::Unreadable(_))
        ));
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
