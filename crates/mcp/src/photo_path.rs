//! How the tools name photos: a photo by the path of its RAW file, and a **Virtual copy** by
//! that path followed by `.copy-<n>` (`photo.ARW.copy-2`), which is the path of the copy's
//! **Sidecar** without `.rohdit`. Every tool takes such a path, so an agent tells a copy from
//! its photo and cannot change one while it means the other.

use std::path::{Path, PathBuf};

use rohditor_sidecar::{PhotoId, SIDECAR_SUFFIX, parse_copy_sidecar_name};

/// The path that names `id` in the tools.
#[must_use]
pub fn photo_path(id: &PhotoId) -> PathBuf {
    if id.is_original() {
        return id.path.clone();
    }
    // Without its `.rohdit` extension.
    id.sidecar_path()
        .map_or_else(|| id.path.clone(), |sidecar| sidecar.with_extension(""))
}

/// The virtual copy that `path` names, if it has the form of one. It need not exist.
pub(crate) fn parse_copy_path(path: &Path) -> Option<PhotoId> {
    let mut sidecar_name = path.file_name()?.to_os_string();
    sidecar_name.push(SIDECAR_SUFFIX);
    let (source_name, copy) = parse_copy_sidecar_name(&sidecar_name)?;
    Some(PhotoId::virtual_copy(
        path.with_file_name(source_name),
        copy,
    ))
}

/// Whether two identities name the same photo or the same virtual copy, following symlinks.
///
/// Equal paths match without touching the disk, and paths with different file names are
/// treated as different files, so listing a folder of thousands of photos against the active
/// document costs no stat calls for the non-matching entries.
#[must_use]
pub fn same_photo(a: &PhotoId, b: &PhotoId) -> bool {
    a.copy == b.copy
        && (a.path == b.path
            || (a.path.file_name() == b.path.file_name()
                && same_file::is_same_file(&a.path, &b.path).unwrap_or(false)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_copy_is_named_by_its_photo_and_number() {
        let photo = PhotoId::original("/shoot/a.ARW");
        let copy = PhotoId::virtual_copy("/shoot/a.ARW", 12);
        assert_eq!(photo_path(&photo), Path::new("/shoot/a.ARW"));
        assert_eq!(photo_path(&copy), Path::new("/shoot/a.ARW.copy-12"));
        assert_eq!(parse_copy_path(&photo_path(&copy)), Some(copy));
        for other in ["/shoot/a.ARW", "/shoot/a.ARW.copy-1", "/shoot/.copy-2", "/"] {
            assert_eq!(parse_copy_path(Path::new(other)), None, "{other}");
        }
    }

    #[test]
    fn a_copy_is_not_the_same_photo_as_its_original() {
        let photo = PhotoId::original("/shoot/a.ARW");
        let copy = PhotoId::virtual_copy("/shoot/a.ARW", 2);
        assert!(same_photo(&photo, &photo));
        assert!(same_photo(&copy, &copy));
        assert!(!same_photo(&photo, &copy));
        assert!(!same_photo(
            &copy,
            &PhotoId::virtual_copy("/shoot/a.ARW", 3)
        ));
    }
}
