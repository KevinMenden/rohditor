//! Transactional file replacement for configuration and sidecar files.
//!
//! Callers choose the paths; this crate never resolves a config directory. The app runtime uses it
//! for its own files too.

use std::ffi::OsStr;
use std::fs::{self, OpenOptions};
use std::io::{self, Write};
use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering};

static NEXT_TEMP_FILE: AtomicU64 = AtomicU64::new(0);

/// Replace one complete configuration file with another. The uniquely named
/// sibling prevents concurrent processes from sharing a partial temporary
/// file; rename is atomic on the supported Linux filesystem boundary.
pub fn write_transactionally(path: &Path, contents: &[u8]) -> io::Result<()> {
    write_transactionally_with(path, contents, |from, to| fs::rename(from, to))
}

/// The name of the file that the hidden temporary file `name` was to become, or `None` if it is not
/// one of [`write_transactionally`]. One stays behind when the process ends in the middle of a write.
#[must_use]
pub fn temporary_file_target(name: &str) -> Option<&str> {
    let name = name.strip_prefix('.')?.strip_suffix(".tmp")?;
    let (name, sequence) = name.rsplit_once('.')?;
    let (target, process) = name.rsplit_once('.')?;
    let is_number = |text: &str| !text.is_empty() && text.bytes().all(|b| b.is_ascii_digit());
    (is_number(process) && is_number(sequence) && !target.is_empty()).then_some(target)
}

/// Write a file that must not exist yet ([`io::ErrorKind::AlreadyExists`]). It is removed again if
/// it cannot be written completely.
pub(crate) fn write_new(path: &Path, contents: &[u8]) -> io::Result<()> {
    let mut file = OpenOptions::new().write(true).create_new(true).open(path)?;
    let written = file.write_all(contents).and_then(|()| file.sync_all());
    drop(file);
    if written.is_err() {
        let _ = fs::remove_file(path);
    }
    written
}

fn write_transactionally_with(
    path: &Path,
    contents: &[u8],
    rename: impl FnOnce(&Path, &Path) -> io::Result<()>,
) -> io::Result<()> {
    let directory = path.parent().ok_or_else(|| {
        io::Error::new(
            io::ErrorKind::InvalidInput,
            "configuration file has no parent directory",
        )
    })?;
    fs::create_dir_all(directory)?;

    let sequence = NEXT_TEMP_FILE.fetch_add(1, Ordering::Relaxed);
    let file_name = path
        .file_name()
        .unwrap_or_else(|| OsStr::new("settings.json"))
        .to_string_lossy();
    let temporary = directory.join(format!(
        ".{file_name}.{}.{}.tmp",
        std::process::id(),
        sequence
    ));

    let result = (|| {
        let mut file = OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&temporary)?;
        file.write_all(contents)?;
        file.flush()?;
        file.sync_all()?;
        drop(file);
        rename(&temporary, path)
    })();
    if result.is_err() {
        let _ = fs::remove_file(&temporary);
    }
    result
}

#[cfg(test)]
mod tests {
    use std::path::{Path, PathBuf};
    use std::sync::atomic::{AtomicU64, Ordering};

    use super::*;

    static NEXT_DIRECTORY: AtomicU64 = AtomicU64::new(0);

    struct TestDirectory(PathBuf);

    impl TestDirectory {
        fn new() -> Self {
            let id = NEXT_DIRECTORY.fetch_add(1, Ordering::Relaxed);
            let path = std::env::temp_dir().join(format!(
                "rohditor-desktop-storage-{}-{id}",
                std::process::id()
            ));
            fs::create_dir(&path).expect("create storage test directory");
            Self(path)
        }

        fn path(&self) -> &Path {
            &self.0
        }
    }

    impl Drop for TestDirectory {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn a_temporary_file_names_its_target() {
        let directory = TestDirectory::new();
        let path = directory.path().join("a.ARW.rohdit");
        write_transactionally_with(&path, b"contents", |temporary, target| {
            let name = temporary.file_name().and_then(OsStr::to_str).expect("name");
            assert_eq!(temporary_file_target(name), Some("a.ARW.rohdit"));
            fs::rename(temporary, target)
        })
        .expect("write");
        for name in [
            "a.ARW.rohdit",
            ".a.ARW.rohdit",
            ".tmp",
            ".a.ARW.tmp",
            "a.1.2.tmp",
        ] {
            assert_eq!(temporary_file_target(name), None, "{name}");
        }
    }

    #[test]
    fn failed_rename_preserves_the_previous_complete_file() {
        let directory = TestDirectory::new();
        let path = directory.path().join("settings.json");
        fs::write(&path, b"old complete contents").expect("write old settings");

        let error = write_transactionally_with(&path, b"new contents", |_, _| {
            Err(io::Error::new(io::ErrorKind::PermissionDenied, "simulated"))
        })
        .expect_err("simulated rename should fail");

        assert_eq!(error.kind(), io::ErrorKind::PermissionDenied);
        assert_eq!(
            fs::read(&path).expect("old settings remain"),
            b"old complete contents"
        );
        assert_eq!(
            fs::read_dir(directory.path())
                .expect("read test directory")
                .count(),
            1
        );
    }
}
