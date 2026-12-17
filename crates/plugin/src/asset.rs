//! `host.read-asset`: read-only access to files in a plugin's own folder.
//!
//! Names are relative `/`-separated paths. Anything that could leave the folder is refused:
//! absolute paths, `.` and `..`, backslashes, drive prefixes, NUL bytes, and symlinks anywhere
//! along the path. Files are size-capped so a plugin cannot make the host read a huge file.

use std::fs::File;
use std::io::Read;
use std::path::{Path, PathBuf};

/// Default cap for one asset read: 16 MiB.
pub const DEFAULT_MAX_ASSET_BYTES: u64 = 16 * 1024 * 1024;

/// Read `name` from `bundle_dir`, refusing anything outside it or larger than `max_bytes`.
///
/// Errors are messages for the plugin (they cross the WIT boundary as `err(string)`), so they
/// name the asset but never the host's absolute paths.
pub fn read_asset(bundle_dir: &Path, name: &str, max_bytes: u64) -> Result<Vec<u8>, String> {
    let path = resolve_bundle_path(bundle_dir, name)?;
    if !path.is_file() {
        return Err(format!("asset {name:?} is not a file"));
    }
    let file = File::open(&path).map_err(|_| format!("asset {name:?} cannot be opened"))?;
    let length = file
        .metadata()
        .map_err(|_| format!("asset {name:?} cannot be read"))?
        .len();
    if length > max_bytes {
        return Err(format!(
            "asset {name:?} is {length} bytes, more than the limit of {max_bytes}"
        ));
    }
    // `take` guards against the file growing between the size check and the read.
    let mut bytes = Vec::with_capacity(usize::try_from(length).unwrap_or(0));
    file.take(max_bytes.saturating_add(1))
        .read_to_end(&mut bytes)
        .map_err(|_| format!("asset {name:?} cannot be read"))?;
    if bytes.len() as u64 > max_bytes {
        return Err(format!(
            "asset {name:?} is larger than the limit of {max_bytes} bytes"
        ));
    }
    Ok(bytes)
}

/// The path of `name` inside `bundle_dir`, after checking its syntax and that no component
/// is a symlink and the result is inside the (canonical) folder. The caller checks
/// whether it needs a regular file or a directory.
pub fn resolve_bundle_path(bundle_dir: &Path, name: &str) -> Result<PathBuf, String> {
    check_name(name)?;
    let root = bundle_dir
        .canonicalize()
        .map_err(|_| "the plugin folder cannot be read".to_owned())?;
    let mut path = root.clone();
    for component in name.split('/') {
        path.push(component);
        let metadata = std::fs::symlink_metadata(&path)
            .map_err(|_| format!("asset {name:?} does not exist"))?;
        if metadata.file_type().is_symlink() {
            return Err(format!("asset {name:?} goes through a symlink"));
        }
    }
    // Belt and braces: the walk above already refuses symlinks and `..`.
    let canonical = path
        .canonicalize()
        .map_err(|_| format!("asset {name:?} cannot be resolved"))?;
    if !canonical.starts_with(&root) {
        return Err(format!("asset {name:?} is outside the plugin folder"));
    }
    Ok(canonical)
}

/// Refuse names that are not plain relative `/`-separated paths.
pub(crate) fn check_name(name: &str) -> Result<(), String> {
    let refuse = |why: &str| Err(format!("asset name {name:?} {why}"));
    if name.is_empty() {
        return refuse("is empty");
    }
    if name.contains('\0') {
        return refuse("contains a NUL byte");
    }
    if name.contains('\\') {
        return refuse("contains a backslash (use '/')");
    }
    // Rejecting ':' covers Windows drive prefixes ("C:") and alternate data streams.
    if name.contains(':') {
        return refuse("contains ':'");
    }
    if name.starts_with('/') {
        return refuse("is absolute");
    }
    if name
        .split('/')
        .any(|component| matches!(component, "" | "." | ".."))
    {
        return refuse("has an empty, '.' or '..' component");
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn bundle() -> tempfile::TempDir {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir(dir.path().join("luts")).unwrap();
        std::fs::write(dir.path().join("luts/film.cube"), b"LUT").unwrap();
        std::fs::write(dir.path().join("big.bin"), vec![7_u8; 1000]).unwrap();
        dir
    }

    #[test]
    fn reads_a_nested_asset() {
        let dir = bundle();
        assert_eq!(
            read_asset(dir.path(), "luts/film.cube", 1024).unwrap(),
            b"LUT"
        );
    }

    #[test]
    fn refuses_names_that_could_leave_the_folder() {
        let dir = bundle();
        for name in [
            "",
            "/etc/passwd",
            "../outside",
            "luts/../big.bin",
            "./big.bin",
            "luts//film.cube",
            "luts\\film.cube",
            "C:/Windows",
            "big.bin\0",
            "luts/",
        ] {
            assert!(
                read_asset(dir.path(), name, 1024).is_err(),
                "{name:?} must be refused"
            );
        }
    }

    #[test]
    fn refuses_directories_and_missing_files() {
        let dir = bundle();
        assert!(read_asset(dir.path(), "luts", 1024).is_err());
        assert!(read_asset(dir.path(), "missing.bin", 1024).is_err());
    }

    #[test]
    fn caps_the_size() {
        let dir = bundle();
        assert_eq!(read_asset(dir.path(), "big.bin", 1000).unwrap().len(), 1000);
        let error = read_asset(dir.path(), "big.bin", 999).unwrap_err();
        assert!(error.contains("limit"), "{error}");
    }

    #[cfg(unix)]
    #[test]
    fn refuses_symlinks_anywhere_along_the_path() {
        let dir = bundle();
        let outside = tempfile::tempdir().unwrap();
        std::fs::write(outside.path().join("secret"), b"secret").unwrap();
        std::os::unix::fs::symlink(outside.path().join("secret"), dir.path().join("link")).unwrap();
        std::os::unix::fs::symlink(dir.path().join("luts"), dir.path().join("linked-dir")).unwrap();
        assert!(read_asset(dir.path(), "link", 1024).is_err());
        // Even a symlink that stays inside the folder is refused.
        assert!(read_asset(dir.path(), "linked-dir/film.cube", 1024).is_err());
    }
}
