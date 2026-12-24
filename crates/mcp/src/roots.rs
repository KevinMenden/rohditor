//! The folders a headless server may read, and the check every requested path goes through.

use std::io;
use std::path::{Path, PathBuf};

use rohditor_sidecar::PhotoId;

use crate::host::HostError;
use crate::photo_path::parse_copy_path;

/// The root folders, resolved once. A path is inside when, with links and `..` resolved, it is
/// a root or lies below one, so neither a symlink nor `../` leads out.
#[derive(Debug, Clone)]
pub struct Roots {
    folders: Vec<PathBuf>,
}

impl Roots {
    /// Resolve the root folders. Fails when one does not exist or is not a folder.
    pub fn new(folders: impl IntoIterator<Item = PathBuf>) -> io::Result<Self> {
        let mut resolved = Vec::new();
        for folder in folders {
            let canonical = folder.canonicalize().map_err(|error| {
                io::Error::new(error.kind(), format!("{}: {error}", folder.display()))
            })?;
            if !canonical.is_dir() {
                return Err(io::Error::new(
                    io::ErrorKind::NotADirectory,
                    format!("{} is not a folder", folder.display()),
                ));
            }
            resolved.push(canonical);
        }
        if resolved.is_empty() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "at least one root folder is needed",
            ));
        }
        Ok(Self { folders: resolved })
    }

    /// The first root: where relative paths start and the default folder to list.
    pub fn first(&self) -> &Path {
        &self.folders[0]
    }

    /// The canonical form of `path` when it lies inside a root. A relative path is taken
    /// relative to the first root.
    pub fn resolve(&self, path: &Path) -> Result<PathBuf, HostError> {
        let joined = self.first().join(path);
        let canonical = joined.canonicalize().map_err(|error| match error.kind() {
            io::ErrorKind::NotFound => HostError::NotFound {
                path: path.to_owned(),
            },
            _ => HostError::failed("could not resolve", path, error),
        })?;
        if self.folders.iter().any(|root| canonical.starts_with(root)) {
            Ok(canonical)
        } else {
            Err(HostError::OutsideRoots {
                path: path.to_owned(),
                roots: self.describe(),
            })
        }
    }

    /// The photo or **Virtual copy** that `path` names (see [`crate::photo_path`]), with the RAW
    /// file's path resolved like [`Self::resolve`]. A copy exists while its sidecar does.
    pub(crate) fn resolve_photo(&self, path: &Path) -> Result<PhotoId, HostError> {
        let not_found = || HostError::NotFound {
            path: path.to_owned(),
        };
        let id = match self.resolve(path) {
            Err(HostError::NotFound { .. }) => {
                let named = parse_copy_path(path).ok_or_else(not_found)?;
                let source = self.resolve(&named.path).map_err(|error| match error {
                    HostError::NotFound { .. } => not_found(),
                    other => other,
                })?;
                PhotoId {
                    path: source,
                    copy: named.copy,
                }
            }
            resolved => PhotoId::original(resolved?),
        };
        if !id.path.is_file() {
            return Err(HostError::NotAPhoto { path: id.path });
        }
        if !copy_exists(&id) {
            return Err(not_found());
        }
        Ok(id)
    }

    fn describe(&self) -> String {
        let names: Vec<_> = self
            .folders
            .iter()
            .map(|folder| folder.display().to_string())
            .collect();
        names.join(", ")
    }
}

/// Whether a virtual copy still has its sidecar, without which there is no such copy. Always
/// true for an original photo.
pub(crate) fn copy_exists(id: &PhotoId) -> bool {
    id.is_original() || id.sidecar_path().is_some_and(|sidecar| sidecar.is_file())
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use std::fs;

    use super::*;

    #[test]
    fn paths_inside_a_root_resolve_and_others_are_refused() {
        let scratch = tempfile::tempdir().unwrap();
        let root = scratch.path().join("photos");
        fs::create_dir_all(root.join("trip")).unwrap();
        fs::write(root.join("trip/a.ARW"), b"x").unwrap();
        fs::write(scratch.path().join("secret.ARW"), b"x").unwrap();
        let roots = Roots::new([root.clone()]).unwrap();
        let root = root.canonicalize().unwrap();

        assert_eq!(
            roots.resolve(Path::new("trip/a.ARW")).unwrap(),
            root.join("trip/a.ARW")
        );
        assert_eq!(
            roots.resolve(&root.join("trip")).unwrap(),
            root.join("trip")
        );
        assert_eq!(roots.resolve(Path::new("")).unwrap(), root);
        for outside in [
            scratch.path().join("secret.ARW"),
            PathBuf::from("../secret.ARW"),
            PathBuf::from("trip/../../secret.ARW"),
        ] {
            assert!(
                matches!(roots.resolve(&outside), Err(HostError::OutsideRoots { .. })),
                "{outside:?}"
            );
        }
        assert!(matches!(
            roots.resolve(Path::new("missing.ARW")),
            Err(HostError::NotFound { .. })
        ));
    }

    #[cfg(unix)]
    #[test]
    fn a_link_out_of_the_root_is_refused() {
        let scratch = tempfile::tempdir().unwrap();
        let root = scratch.path().join("photos");
        fs::create_dir(&root).unwrap();
        fs::write(scratch.path().join("secret.ARW"), b"x").unwrap();
        std::os::unix::fs::symlink(scratch.path().join("secret.ARW"), root.join("link.ARW"))
            .unwrap();
        let roots = Roots::new([root]).unwrap();
        assert!(matches!(
            roots.resolve(Path::new("link.ARW")),
            Err(HostError::OutsideRoots { .. })
        ));
    }

    #[test]
    fn roots_must_be_existing_folders() {
        let scratch = tempfile::tempdir().unwrap();
        let file = scratch.path().join("a.ARW");
        fs::write(&file, b"x").unwrap();
        assert!(Roots::new([file]).is_err());
        assert!(Roots::new([scratch.path().join("missing")]).is_err());
        assert!(Roots::new([]).is_err());
    }
}
