//! Whole sidecar files as bytes, for a sync that moves them between devices.

use std::fs;
use std::io;
use std::path::Path;

use super::{SidecarError, lock_sidecars, parse_project, read_sidecar, version};
use crate::storage;

/// Whether `bytes` are a sidecar that this version can read, or one that a newer version wrote.
/// Anything else is damaged, such as a file that was only partly copied.
#[must_use]
pub fn is_sidecar(bytes: &[u8]) -> bool {
    version::is_newer(bytes) || parse_project(Path::new(""), bytes).is_ok()
}

/// Whether a sidecar holds nothing but a rating, color label and pick flag. Rohditor removes such
/// a sidecar when they are cleared, so only then does a missing file mean that.
#[must_use]
pub fn holds_only_marks(bytes: &[u8]) -> bool {
    !version::is_newer(bytes)
        && parse_project(Path::new(""), bytes).is_ok_and(|project| {
            project.recipe.is_none() && project.metadata.is_empty() && project.snapshots.is_empty()
        })
}

/// Replace the sidecar file at `path`, or remove it when `new` is `None`, unless it is no longer
/// what the caller read (`expected`, `None` for no file). Returns whether it was replaced. No
/// change made in this process between the read and this call is ever overwritten.
pub fn replace_sidecar(
    path: &Path,
    expected: Option<&[u8]>,
    new: Option<&[u8]>,
) -> Result<bool, SidecarError> {
    let _writing = lock_sidecars();
    if read_sidecar(path)?.as_deref() != expected {
        return Ok(false);
    }
    let written = match new {
        Some(bytes) => storage::write_transactionally(path, bytes),
        None => match fs::remove_file(path) {
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
            result => result,
        },
    };
    written.map_err(|source| SidecarError::Write {
        path: path.to_owned(),
        source,
    })?;
    Ok(true)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_sidecar_is_replaced_only_while_it_is_what_was_read() {
        let folder = tempfile::tempdir().expect("scratch folder");
        let path = folder.path().join("a.ARW.rohdit");
        let replace = |expected, new| replace_sidecar(&path, expected, new).expect("replace");
        assert!(!replace(Some(b"old"), Some(b"new")), "there is no file");
        assert!(replace(None, Some(b"new")));
        assert!(!replace(None, Some(b"other")), "there is a file");
        assert!(!replace(Some(b"old"), None));
        assert_eq!(fs::read(&path).expect("read"), b"new");
        assert!(replace(Some(b"new"), None));
        assert!(!path.exists());
    }

    #[test]
    fn damaged_newer_and_marks_only_sidecars_are_told_apart() {
        let marks = br#"{"format_version":1,"marks":{"rating":2}}"#;
        assert!(is_sidecar(marks) && holds_only_marks(marks));
        let titled = br#"{"format_version":1,"marks":{"rating":2},"metadata":{"title":"Dawn"}}"#;
        assert!(is_sidecar(titled) && !holds_only_marks(titled));
        let newer = br#"{"format_version":999,"marks":{"rating":2},"location":"Lisbon"}"#;
        assert!(is_sidecar(newer) && !holds_only_marks(newer));
        let cut_off = &marks[..20];
        assert!(!is_sidecar(cut_off) && !holds_only_marks(cut_off));
    }
}
