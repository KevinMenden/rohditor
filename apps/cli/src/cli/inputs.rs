//! Turning the command line's inputs (files, folders, glob patterns) into the
//! list of RAW files to work on.

use std::collections::HashSet;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail};
use rohditor_catalog::{list_folder, scan_files};

/// Every input in order, each file once. A file named explicitly is taken as
/// it is (the decoder decides whether it is a RAW); folders and glob patterns
/// contribute the files they find.
pub(super) fn resolve_inputs(inputs: &[PathBuf], recursive: bool) -> Result<Vec<PathBuf>> {
    let mut files = Vec::new();
    for input in inputs {
        if input.is_dir() {
            let found = raw_files_in(input, recursive)?;
            if found.is_empty() {
                bail!("no supported RAW files in {}", input.display());
            }
            files.extend(found);
        } else if input.exists() {
            files.push(input.clone());
        } else if let Some(pattern) = glob_pattern(input) {
            let matched = files_matching(pattern)?;
            if matched.is_empty() {
                bail!("no files match {pattern}");
            }
            files.extend(matched);
        } else {
            bail!("{} does not exist", input.display());
        }
    }
    // The same file under two spellings (`a.ARW`, `./a.ARW`) counts once.
    let mut seen = HashSet::new();
    files.retain(|file| seen.insert(file.canonicalize().unwrap_or_else(|_| file.clone())));
    Ok(files)
}

/// The supported, visible RAW files of a folder, then those of its subfolders
/// when `recursive`, each folder in natural name order.
fn raw_files_in(folder: &Path, recursive: bool) -> Result<Vec<PathBuf>> {
    let listing = list_folder(folder)?;
    let mut files = listing.files;
    if recursive {
        for subfolder in listing.folders {
            files.extend(raw_files_in(&subfolder, true)?);
        }
    }
    Ok(files)
}

/// The input as a glob pattern, when it names no existing path but contains
/// a wildcard (a shell has usually expanded unquoted patterns already).
fn glob_pattern(input: &Path) -> Option<&str> {
    input.to_str().filter(|text| text.contains(['*', '?', '[']))
}

fn files_matching(pattern: &str) -> Result<Vec<PathBuf>> {
    let mut files = Vec::new();
    for entry in glob::glob(pattern).with_context(|| format!("invalid glob pattern {pattern}"))? {
        let path = entry.with_context(|| format!("could not read a match of {pattern}"))?;
        if path.is_file() {
            files.push(path);
        }
    }
    // Natural order, like the files of a folder, so `{seq}` numbers do not
    // depend on how the photos were named on the command line.
    Ok(scan_files(&files)
        .iter()
        .map(|file| file.path().to_owned())
        .collect())
}

#[cfg(test)]
mod tests {
    // Tests unwrap freely; a failure panics with a useful backtrace anyway.
    #![allow(clippy::unwrap_used)]

    use std::fs;
    use std::sync::atomic::{AtomicU64, Ordering};

    use super::*;

    static NEXT_DIRECTORY: AtomicU64 = AtomicU64::new(0);

    /// A scratch folder with `a.ARW`, `b10.arw`, `b2.arw`, `notes.txt` and
    /// `sub/c.ARW`, removed on drop.
    struct Shoot(PathBuf);

    impl Shoot {
        fn new() -> Self {
            let id = NEXT_DIRECTORY.fetch_add(1, Ordering::Relaxed);
            let root = std::env::temp_dir()
                .join(format!("rohditor-cli-inputs-{}-{id}", std::process::id()));
            fs::create_dir_all(root.join("sub")).expect("create folders");
            for name in ["a.ARW", "b10.arw", "b2.arw", "notes.txt", "sub/c.ARW"] {
                fs::write(root.join(name), b"x").expect("create file");
            }
            Self(root)
        }

        fn path(&self, name: &str) -> PathBuf {
            self.0.join(name)
        }
    }

    impl Drop for Shoot {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    /// The files relative to `root`, with `/` between folders on every platform.
    fn names(root: &Path, files: &[PathBuf]) -> Vec<String> {
        files
            .iter()
            .map(|file| {
                let relative = file.strip_prefix(root).expect("inside the shoot");
                let parts: Vec<_> = relative
                    .iter()
                    .map(|part| part.to_string_lossy().into_owned())
                    .collect();
                parts.join("/")
            })
            .collect()
    }

    #[test]
    fn a_folder_lists_its_raw_files_in_natural_order() {
        let shoot = Shoot::new();
        let files = resolve_inputs(std::slice::from_ref(&shoot.0), false).unwrap();
        assert_eq!(names(&shoot.0, &files), ["a.ARW", "b2.arw", "b10.arw"]);
    }

    #[test]
    fn recursion_adds_subfolders_after_the_folders_own_files() {
        let shoot = Shoot::new();
        let files = resolve_inputs(std::slice::from_ref(&shoot.0), true).unwrap();
        assert_eq!(
            names(&shoot.0, &files),
            ["a.ARW", "b2.arw", "b10.arw", "sub/c.ARW"]
        );
    }

    #[test]
    fn explicit_files_keep_their_order_and_appear_once() {
        let shoot = Shoot::new();
        let inputs = [
            shoot.path("b2.arw"),
            shoot.path("notes.txt"),
            shoot.path("b2.arw"),
            shoot.path("a.ARW"),
        ];
        let files = resolve_inputs(&inputs, false).unwrap();
        assert_eq!(names(&shoot.0, &files), ["b2.arw", "notes.txt", "a.ARW"]);

        // Another spelling of the same file is the same file.
        let respelled = shoot.0.join("sub").join("..").join("a.ARW");
        let files = resolve_inputs(&[shoot.path("a.ARW"), respelled], false).unwrap();
        assert_eq!(names(&shoot.0, &files), ["a.ARW"]);
    }

    #[test]
    fn a_quoted_glob_is_expanded_to_files_only() {
        let shoot = Shoot::new();
        let pattern = shoot.0.join("*").join("*.ARW");
        let files = resolve_inputs(&[pattern], false).unwrap();
        assert_eq!(names(&shoot.0, &files), ["sub/c.ARW"]);

        let pattern = shoot.0.join("b*.arw");
        let files = resolve_inputs(&[pattern], false).unwrap();
        assert_eq!(names(&shoot.0, &files), ["b2.arw", "b10.arw"]);
    }

    #[test]
    fn inputs_that_find_nothing_are_errors() {
        let shoot = Shoot::new();
        fs::create_dir(shoot.path("empty")).unwrap();
        for input in [
            shoot.path("empty"),
            shoot.path("missing.ARW"),
            shoot.path("*.nef"),
        ] {
            assert!(
                resolve_inputs(std::slice::from_ref(&input), true).is_err(),
                "{input:?}"
            );
        }
    }
}
