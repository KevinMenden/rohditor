//! Identity of a photo or one of its **Virtual copies**.
//!
//! A photo is identified by its source RAW path and an optional copy number.
//! `None` is the photo itself; `Some(n)` (`n >= 2`) is virtual copy `n`, stored
//! in its own sidecar `<file_name>.copy-<n>.rohdit` beside the RAW.

use std::ffi::OsStr;
use std::fmt;
use std::fs;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

/// Suffix of every Rohditor sidecar file.
pub const SIDECAR_SUFFIX: &str = ".rohdit";

/// Marker separating a RAW filename from a virtual copy number in its sidecar name.
pub const COPY_MARKER: &str = ".copy-";

/// Lowest copy number for a virtual copy (the photo itself is `None`).
pub const MIN_COPY_NUMBER: u32 = 2;

/// Identifies one photo or a **Virtual copy** of it.
///
/// The photo itself has `copy: None`, so its sidecar name (`photo.ARW.rohdit`),
/// cache keys and index rows match what Rohditor used before virtual copies.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub struct PhotoId {
    pub path: PathBuf,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub copy: Option<u32>,
}

impl PhotoId {
    /// Identify the original photo at `path`.
    #[must_use]
    pub fn original(path: impl Into<PathBuf>) -> Self {
        Self {
            path: path.into(),
            copy: None,
        }
    }

    /// Identify virtual copy `copy` of the photo at `path`.
    ///
    /// # Panics
    ///
    /// Panics if `copy < MIN_COPY_NUMBER`.
    #[must_use]
    pub fn virtual_copy(path: impl Into<PathBuf>, copy: u32) -> Self {
        assert!(
            copy >= MIN_COPY_NUMBER,
            "virtual copy number must be at least {MIN_COPY_NUMBER}, got {copy}"
        );
        Self {
            path: path.into(),
            copy: Some(copy),
        }
    }

    /// Build a `PhotoId` from a path and optional copy number, returning `None`
    /// if `copy` is below [`MIN_COPY_NUMBER`].
    #[must_use]
    pub fn new(path: impl Into<PathBuf>, copy: Option<u32>) -> Option<Self> {
        if copy.is_some_and(|n| n < MIN_COPY_NUMBER) {
            return None;
        }
        Some(Self {
            path: path.into(),
            copy,
        })
    }

    /// Build a `PhotoId` from a validated path and optional copy number.
    ///
    /// # Panics
    ///
    /// Panics if `copy` is `Some(n)` with `n < MIN_COPY_NUMBER`.
    #[must_use]
    pub fn from_copy(path: impl Into<PathBuf>, copy: Option<u32>) -> Self {
        match copy {
            Some(copy) => Self::virtual_copy(path, copy),
            None => Self::original(path),
        }
    }

    /// Source RAW path on disk.
    #[must_use]
    pub fn path(&self) -> &Path {
        &self.path
    }

    /// Copy number, or `None` for the photo itself.
    #[must_use]
    pub const fn copy(&self) -> Option<u32> {
        self.copy
    }

    /// `true` for a virtual copy (`copy.is_some()`).
    #[must_use]
    pub const fn is_copy(&self) -> bool {
        self.copy.is_some()
    }

    /// `true` for the photo itself (`copy.is_none()`).
    #[must_use]
    pub const fn is_original(&self) -> bool {
        self.copy.is_none()
    }

    /// Return the `.rohdit` sidecar path for this photo or virtual copy.
    ///
    /// - Original: `<file_name>.rohdit`
    /// - Copy `n`: `<file_name>.copy-<n>.rohdit`
    #[must_use]
    pub fn sidecar_path(&self) -> Option<PathBuf> {
        let file_name = self.path.file_name()?;
        let mut sidecar_name = file_name.to_os_string();
        if let Some(copy) = self.copy {
            sidecar_name.push(COPY_MARKER);
            sidecar_name.push(copy.to_string());
        }
        sidecar_name.push(SIDECAR_SUFFIX);
        Some(
            self.path
                .parent()
                .unwrap_or_else(|| Path::new("."))
                .join(sidecar_name),
        )
    }

    /// Display label for a virtual copy (for example `"Copy 2"`), or `None`
    /// for the photo itself.
    #[must_use]
    pub fn copy_label(&self) -> Option<String> {
        self.copy.map(|n| format!("Copy {n}"))
    }
}

impl fmt::Display for PhotoId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self.copy {
            None => write!(f, "{}", self.path.display()),
            Some(n) => write!(f, "{} (copy {n})", self.path.display()),
        }
    }
}

/// If `file_name` is a valid virtual copy sidecar (`<source>.copy-<n>.rohdit`
/// with canonical decimal `n >= MIN_COPY_NUMBER`), return `(source_file_name, n)`.
#[must_use]
pub fn parse_copy_sidecar_name(file_name: &OsStr) -> Option<(String, u32)> {
    let text = file_name.to_str()?;
    let stem = text.strip_suffix(SIDECAR_SUFFIX)?;
    let (source_name, digits) = stem.rsplit_once(COPY_MARKER)?;
    if source_name.is_empty()
        || digits.is_empty()
        || digits.starts_with('0')
        || !digits.bytes().all(|b| b.is_ascii_digit())
    {
        return None;
    }
    let number = digits.parse::<u32>().ok()?;
    if number < MIN_COPY_NUMBER {
        return None;
    }
    Some((source_name.to_owned(), number))
}

/// List the virtual copy numbers that have a sidecar file beside `source`,
/// sorted ascending.
#[must_use]
pub fn list_copy_numbers(source: &Path) -> Vec<u32> {
    let Some(source_name) = source.file_name().and_then(OsStr::to_str) else {
        return Vec::new();
    };
    let parent = source.parent().unwrap_or_else(|| Path::new("."));
    let Ok(entries) = fs::read_dir(parent) else {
        return Vec::new();
    };
    let mut numbers = Vec::new();
    for entry in entries.flatten() {
        let Ok(file_type) = entry.file_type() else {
            continue;
        };
        if !file_type.is_file() {
            continue;
        }
        if let Some((candidate_source, number)) = parse_copy_sidecar_name(&entry.file_name())
            && candidate_source == source_name
        {
            numbers.push(number);
        }
    }
    numbers.sort_unstable();
    numbers
}

/// Return the next unused copy number given the existing ones.
/// Always at least [`MIN_COPY_NUMBER`].
#[must_use]
pub fn next_copy_number(existing: &[u32]) -> u32 {
    existing
        .iter()
        .copied()
        .max()
        .map_or(MIN_COPY_NUMBER, |max| {
            max.max(MIN_COPY_NUMBER - 1).saturating_add(1)
        })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sidecar_paths_match_original_and_virtual_copy_conventions() {
        let raw = Path::new("/photos/DSC0001.ARW");
        let original = PhotoId::original(raw);
        let copy2 = PhotoId::virtual_copy(raw, 2);
        let copy12 = PhotoId::virtual_copy(raw, 12);

        assert_eq!(
            original.sidecar_path(),
            Some(PathBuf::from("/photos/DSC0001.ARW.rohdit"))
        );
        assert_eq!(
            copy2.sidecar_path(),
            Some(PathBuf::from("/photos/DSC0001.ARW.copy-2.rohdit"))
        );
        assert_eq!(
            copy12.sidecar_path(),
            Some(PathBuf::from("/photos/DSC0001.ARW.copy-12.rohdit"))
        );
        assert!(original.is_original());
        assert!(!original.is_copy());
        assert!(copy2.is_copy());
        assert!(!copy2.is_original());
    }

    #[test]
    fn parses_only_canonical_copy_sidecar_names() {
        assert_eq!(
            parse_copy_sidecar_name(OsStr::new("photo.ARW.copy-2.rohdit")),
            Some(("photo.ARW".to_owned(), 2))
        );
        assert_eq!(
            parse_copy_sidecar_name(OsStr::new("my.copy-1.photo.ARW.copy-10.rohdit")),
            Some(("my.copy-1.photo.ARW".to_owned(), 10))
        );
        for invalid in [
            "photo.ARW.rohdit",
            "photo.ARW.copy-0.rohdit",
            "photo.ARW.copy-1.rohdit",
            "photo.ARW.copy-02.rohdit",
            "photo.ARW.copy-abc.rohdit",
            ".copy-2.rohdit",
            "photo.ARW.copy-2.xmp",
            "photo.ARW.copy-.rohdit",
        ] {
            assert_eq!(
                parse_copy_sidecar_name(OsStr::new(invalid)),
                None,
                "expected {invalid} to be rejected"
            );
        }
    }

    #[test]
    fn new_rejects_copy_numbers_below_minimum() {
        assert_eq!(PhotoId::new("a.ARW", None).and_then(|id| id.copy()), None);
        assert_eq!(PhotoId::new("a.ARW", Some(0)), None);
        assert_eq!(PhotoId::new("a.ARW", Some(1)), None);
        assert_eq!(
            PhotoId::new("a.ARW", Some(2)).and_then(|id| id.copy()),
            Some(2)
        );
    }

    #[test]
    fn next_copy_number_starts_at_two_and_advances_past_max() {
        assert_eq!(next_copy_number(&[]), 2);
        assert_eq!(next_copy_number(&[2]), 3);
        assert_eq!(next_copy_number(&[2, 5]), 6);
        assert_eq!(next_copy_number(&[4]), 5);
    }

    #[test]
    fn lists_copy_sidecars_sorted_for_one_source() {
        let dir =
            std::env::temp_dir().join(format!("rohditor-photo-id-list-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).expect("create temp dir");
        let raw = dir.join("a.ARW");
        for name in [
            "a.ARW.rohdit",
            "a.ARW.copy-10.rohdit",
            "a.ARW.copy-2.rohdit",
            "a.ARW.copy-02.rohdit",
            "a.ARW.copy-1.rohdit",
            "b.ARW.copy-3.rohdit",
        ] {
            fs::write(dir.join(name), "{}").expect("write file");
        }
        assert_eq!(list_copy_numbers(&raw), vec![2, 10]);
        let _ = fs::remove_dir_all(&dir);
    }
}
