//! Which files of a folder are synced, by their names.

use rohditor_sidecar::{SIDECAR_SUFFIX, parse_conflict_copy_name};

/// The suffix of a smart preview, as in `rohditor-smartpreview`, which this crate does without
/// because it never looks into one.
const SMART_PREVIEW_SUFFIX: &str = ".rohsmart";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum FileKind {
    Sidecar,
    ConflictCopy,
    SmartPreview,
}

impl FileKind {
    /// `None` for files that are not synced: other formats, hidden files (which an interrupted
    /// write leaves behind), and names that would lead out of the folder.
    pub(crate) fn of(name: &str) -> Option<Self> {
        if name.starts_with('.') || name.contains(['/', '\\']) {
            return None;
        }
        if name.ends_with(SMART_PREVIEW_SUFFIX) {
            Some(Self::SmartPreview)
        } else if parse_conflict_copy_name(name).is_some() {
            Some(Self::ConflictCopy)
        } else if name.ends_with(SIDECAR_SUFFIX) {
            Some(Self::Sidecar)
        } else {
            None
        }
    }

    /// Whether the file is synced both ways: a sidecar or a conflict copy of one.
    pub(crate) fn is_two_way(self) -> bool {
        matches!(self, Self::Sidecar | Self::ConflictCopy)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_sidecars_and_smart_previews_directly_in_the_folder_are_synced() {
        for (name, kind) in [
            ("a.ARW.rohdit", Some(FileKind::Sidecar)),
            ("a.ARW.copy-2.rohdit", Some(FileKind::Sidecar)),
            ("a.ARW.conflict-phone.rohdit", Some(FileKind::ConflictCopy)),
            ("a.ARW.rohsmart", Some(FileKind::SmartPreview)),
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
}
