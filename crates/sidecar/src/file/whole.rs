//! Whole sidecar files as bytes, for a sync that moves them between devices.

use std::fs;
use std::io;
use std::path::Path;

use super::{SidecarError, lock_sidecars, parse_project, read_sidecar, version};
use crate::storage;

/// A sidecar without contents: what a removed one stands for in a merge.
pub const EMPTY_SIDECAR: &[u8] = br#"{"format_version":1}"#;

/// Whether `bytes` are a sidecar that this version can read, or one that a newer version wrote.
/// Anything else is damaged, such as a file that was only partly copied.
#[must_use]
pub fn is_sidecar(bytes: &[u8]) -> bool {
    version::is_newer(bytes) || parse_project(Path::new(""), bytes).is_ok()
}

/// Whether an original photo's sidecar has no recipe, only marks, photo metadata or snapshots.
/// Rohditor removes such a file when the last of them is cleared, but never one with a recipe.
/// `false` for a file that cannot be read completely.
#[must_use]
pub fn is_removed_when_cleared(bytes: &[u8]) -> bool {
    !version::is_newer(bytes)
        && parse_project(Path::new(""), bytes).is_ok_and(|project| project.recipe.is_none())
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
    fn damaged_newer_and_unedited_sidecars_are_told_apart() {
        let titled = br#"{"format_version":1,"marks":{"rating":2},"metadata":{"title":"Dawn"}}"#;
        assert!(is_sidecar(titled) && is_removed_when_cleared(titled));
        assert!(is_sidecar(EMPTY_SIDECAR) && is_removed_when_cleared(EMPTY_SIDECAR));
        let recipe = rohditor_edit::EditRecipe::default();
        let edited = serde_json::json!({"format_version": 1, "recipe": recipe}).to_string();
        assert!(is_sidecar(edited.as_bytes()) && !is_removed_when_cleared(edited.as_bytes()));
        let newer = br#"{"format_version":999,"marks":{"rating":2},"location":"Lisbon"}"#;
        assert!(is_sidecar(newer) && !is_removed_when_cleared(newer));
        let cut_off = &titled[..20];
        assert!(!is_sidecar(cut_off) && !is_removed_when_cleared(cut_off));
    }
}
