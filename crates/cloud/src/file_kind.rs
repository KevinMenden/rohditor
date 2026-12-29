//! Which files of a folder are synced, by their names.

use rohditor_sidecar::{SIDECAR_SUFFIX, parse_conflict_copy_name, temporary_file_target};

/// The suffix of a smart preview, as in `rohditor-smartpreview`, which this crate does without
/// because it never looks into one.
pub(crate) const SMART_PREVIEW_SUFFIX: &str = ".rohsmart";

/// The suffix of a **Shared LUT**, as in `rohditor-lut`.
const SHARED_LUT_SUFFIX: &str = ".rohlut";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum FileKind {
    Sidecar,
    ConflictCopy,
    SmartPreview,
    SharedLut,
}

impl FileKind {
    /// `None` for files that are not synced: other formats, hidden files (which an interrupted
    /// write leaves behind), and names that would lead out of the folder.
    pub(crate) fn of(name: &str) -> Option<Self> {
        if !is_safe_name(name) {
            return None;
        }
        if name.ends_with(SMART_PREVIEW_SUFFIX) {
            Some(Self::SmartPreview)
        } else if name.ends_with(SHARED_LUT_SUFFIX) {
            Some(Self::SharedLut)
        } else if parse_conflict_copy_name(name).is_some() {
            Some(Self::ConflictCopy)
        } else if name.ends_with(SIDECAR_SUFFIX) {
            Some(Self::Sidecar)
        } else {
            None
        }
    }

    /// The kind of the file at `path`, whose folders were checked before.
    pub(crate) fn of_path(path: &str) -> Option<Self> {
        Self::of(path.rsplit_once('/').map_or(path, |(_, name)| name))
    }

    /// Whether the file is synced both ways: a sidecar or a conflict copy of one.
    pub(crate) fn is_two_way(self) -> bool {
        matches!(self, Self::Sidecar | Self::ConflictCopy)
    }
}

/// Whether a file or folder of this name is synced: it is not hidden, and cannot lead out of the
/// folder it is in.
pub(crate) fn is_safe_name(name: &str) -> bool {
    !name.is_empty() && !name.starts_with('.') && !name.contains(['/', '\\'])
}

/// Whether this is what a download of a smart preview or LUT leaves behind when the app is stopped in
/// the middle of it: the temporary file of `rohditor_sidecar::write_transactionally`.
pub(crate) fn is_partial_download(name: &str) -> bool {
    temporary_file_target(name).is_some_and(|name| {
        name.ends_with(SMART_PREVIEW_SUFFIX) || name.ends_with(SHARED_LUT_SUFFIX)
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_our_files_are_synced() {
        for (name, kind) in [
            ("a.ARW.rohdit", Some(FileKind::Sidecar)),
            ("a.ARW.copy-2.rohdit", Some(FileKind::Sidecar)),
            ("a.ARW.conflict-phone.rohdit", Some(FileKind::ConflictCopy)),
            (
                "a.ARW-laptop-safeBackup-0001.rohdit",
                Some(FileKind::ConflictCopy),
            ),
            ("a.ARW.rohsmart", Some(FileKind::SmartPreview)),
            ("0a1b.rohlut", Some(FileKind::SharedLut)),
            ("a.cube", None),
            ("a.ARW", None),
            ("a.ARW.rohdit.unreadable", None),
            ("a.ARW.copy-2.rohdit.2.unreadable", None),
            ("a.xmp", None),
            (".a.ARW.rohdit", None),
            (".a.ARW.rohdit.12.0.tmp", None),
            ("../a.ARW.rohdit", None),
            ("..\\a.ARW.rohdit", None),
        ] {
            assert_eq!(FileKind::of(name), kind, "{name}");
        }
    }

    #[test]
    fn only_the_temporary_files_of_downloads_are_partial_downloads() {
        assert!(is_partial_download(".a.ARW.rohsmart.12.0.tmp"));
        assert!(is_partial_download(".0a1b.rohlut.12.0.tmp"));
        for name in [
            "a.ARW.rohsmart",
            "a.ARW.rohsmart.12.0.tmp",
            ".a.ARW.rohsmart",
            // The app may be writing it now.
            ".a.ARW.rohdit.12.0.tmp",
            ".rohsmart.tmp",
        ] {
            assert!(!is_partial_download(name), "{name}");
        }
    }
}
