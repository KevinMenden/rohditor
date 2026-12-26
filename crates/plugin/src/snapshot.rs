//! Immutable bundle snapshots for loaded plugins.
//!
//! A runtime must not read assets through a path that an update or removal can replace. Snapshots
//! are content-addressed when a cache directory is available, and temporary with plugin-lifetime
//! cleanup otherwise. The same traversal provides whole-bundle fingerprints for update checks.

use std::fmt::Display;
use std::fs::{self, File, OpenOptions};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};

use sha2::{Digest, Sha256};
use tempfile::TempDir;

use crate::LoadError;

/// A loaded bundle's immutable directory. Temporary snapshots are removed when their last runtime
/// or model-listing owner is dropped; content-addressed cache entries remain for later identical loads.
#[derive(Debug)]
pub struct BundleSnapshot {
    dir: PathBuf,
    fingerprint: String,
    _temporary: Option<TempDir>,
}

impl BundleSnapshot {
    pub fn path(&self) -> &Path {
        &self.dir
    }

    /// Identity of the source bytes copied into this snapshot.
    pub fn fingerprint(&self) -> &str {
        &self.fingerprint
    }
}

/// Hash every relative path and file content in `bundle_dir` for update/removal race checks.
/// Links contribute their target text and special files their metadata, without being followed or
/// opened, so even a broken bundle can be repaired or removed. Snapshots reject special files and
/// preserve links only as harmless placeholders that bundle consumers refuse to follow.
pub fn fingerprint_bundle(bundle_dir: &Path) -> Result<String, LoadError> {
    let mut hasher = Sha256::new();
    visit(bundle_dir, Path::new(""), None, &mut hasher)?;
    Ok(format!("{:x}", hasher.finalize()))
}

pub fn snapshot(bundle_dir: &Path, cache_dir: Option<&Path>) -> Result<BundleSnapshot, LoadError> {
    if let Some(cache_dir) = cache_dir {
        let bundles = cache_dir.join("bundles");
        fs::create_dir_all(&bundles).map_err(|error| io(&bundles, error))?;
        let staging = tempfile::Builder::new()
            .prefix(".staging-")
            .tempdir_in(&bundles)
            .map_err(|error| io(&bundles, error))?;
        let mut hasher = Sha256::new();
        visit(bundle_dir, Path::new(""), Some(staging.path()), &mut hasher)?;
        let fingerprint = format!("{:x}", hasher.finalize());
        let destination = bundles.join(&fingerprint);
        if destination.exists() && !destination.is_dir() {
            return Err(LoadError::Io {
                file: destination.display().to_string(),
                message: "the bundle cache entry is not a directory".to_owned(),
            });
        }
        if !destination.exists() {
            match fs::rename(staging.path(), &destination) {
                Ok(()) => {
                    let _ = staging.keep();
                }
                // Another load, maybe of another process, stored these exact bytes since the check.
                // Its immutable entry wins.
                Err(_) if destination.is_dir() => {}
                Err(error) => return Err(io(&destination, error)),
            }
        }
        return Ok(BundleSnapshot {
            dir: destination,
            fingerprint,
            _temporary: None,
        });
    }

    let temporary = tempfile::Builder::new()
        .prefix("rohditor-plugin-")
        .tempdir()
        .map_err(|error| io(bundle_dir, error))?;
    let dir = temporary.path().to_owned();
    let mut hasher = Sha256::new();
    visit(bundle_dir, Path::new(""), Some(&dir), &mut hasher)?;
    let fingerprint = format!("{:x}", hasher.finalize());
    Ok(BundleSnapshot {
        dir,
        fingerprint,
        _temporary: Some(temporary),
    })
}

/// Visit one bundle in deterministic order, hashing and optionally copying as we go. Regular-file
/// bytes are hashed as copied, so each snapshot is consistent even if its source changes mid-copy.
fn visit(
    source: &Path,
    relative: &Path,
    destination: Option<&Path>,
    hasher: &mut Sha256,
) -> Result<(), LoadError> {
    let metadata = fs::symlink_metadata(source).map_err(|error| io(source, error))?;
    let file_type = metadata.file_type();
    let name = relative.as_os_str().as_encoded_bytes();
    hasher.update((name.len() as u64).to_le_bytes());
    hasher.update(name);
    if file_type.is_symlink() {
        hasher.update(*b"L");
        let target = fs::read_link(source).map_err(|error| io(source, error))?;
        let target = target.as_os_str().as_encoded_bytes();
        hasher.update((target.len() as u64).to_le_bytes());
        hasher.update(target);
        if let Some(destination) = destination {
            // Keep the diagnostic a symlink without retaining a route to its mutable target.
            // Every bundle consumer already refuses links; an accidental follow finds nothing.
            #[cfg(unix)]
            std::os::unix::fs::symlink(".rohditor-rejected-symlink", destination)
                .map_err(|error| io(destination, error))?;
            #[cfg(not(unix))]
            {
                let _ = destination;
                return Err(LoadError::Io {
                    file: source.display().to_string(),
                    message: "symbolic links are not supported in snapshots on this platform"
                        .to_owned(),
                });
            }
        }
        return Ok(());
    }

    if file_type.is_dir() {
        hasher.update(*b"D");
        if let Some(destination) = destination {
            fs::create_dir_all(destination).map_err(|error| io(destination, error))?;
        }
        let mut entries = fs::read_dir(source)
            .map_err(|error| io(source, error))?
            .collect::<Result<Vec<_>, _>>()
            .map_err(|error| io(source, error))?;
        entries.sort_by_key(|entry| entry.file_name());
        for entry in entries {
            let name = entry.file_name();
            let child_relative = relative.join(&name);
            let child_destination = destination.map(|directory| directory.join(&name));
            visit(
                &entry.path(),
                &child_relative,
                child_destination.as_deref(),
                hasher,
            )?;
        }
        return Ok(());
    }
    if !file_type.is_file() {
        if destination.is_some() {
            return Err(LoadError::Io {
                file: source.display().to_string(),
                message: "only regular files and directories are allowed in a plugin bundle"
                    .to_owned(),
            });
        }
        hasher.update(*b"S");
        hasher.update(format!("{file_type:?}").as_bytes());
        hasher.update(metadata.len().to_le_bytes());
        return Ok(());
    }

    hasher.update(*b"F");
    let mut input = File::open(source).map_err(|error| io(source, error))?;
    let mut output = destination
        .map(|path| {
            OpenOptions::new()
                .write(true)
                .create_new(true)
                .open(path)
                .map_err(|error| io(path, error))
        })
        .transpose()?;
    let mut total = 0_u64;
    let mut buffer = [0_u8; 64 * 1024];
    loop {
        let count = input.read(&mut buffer).map_err(|error| io(source, error))?;
        if count == 0 {
            break;
        }
        hasher.update(&buffer[..count]);
        if let Some(output) = &mut output {
            output
                .write_all(&buffer[..count])
                .map_err(|error| io(source, error))?;
        }
        total = total
            .checked_add(count as u64)
            .ok_or_else(|| LoadError::Io {
                file: source.display().to_string(),
                message: "the file is too large to fingerprint".to_owned(),
            })?;
    }
    hasher.update(total.to_le_bytes());
    if let Some(output) = &mut output {
        output.sync_all().map_err(|error| io(source, error))?;
    }
    Ok(())
}

fn io(path: &Path, error: impl Display) -> LoadError {
    LoadError::Io {
        file: path.display().to_string(),
        message: error.to_string(),
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Barrier;
    use std::thread;

    use super::*;

    #[test]
    fn loads_at_the_same_time_share_one_cache_entry() {
        const LOADS: usize = 8;
        let bundle = tempfile::tempdir().expect("a folder");
        fs::write(bundle.path().join("plugin.toml"), "same bytes").expect("a file");
        for _ in 0..50 {
            let cache = tempfile::tempdir().expect("a folder");
            let start = Barrier::new(LOADS);
            thread::scope(|scope| {
                for _ in 0..LOADS {
                    scope.spawn(|| {
                        start.wait();
                        let loaded = snapshot(bundle.path(), Some(cache.path()));
                        assert!(loaded.expect("a snapshot").path().is_dir());
                    });
                }
            });
            let entries = fs::read_dir(cache.path().join("bundles")).expect("the cache");
            assert_eq!(entries.count(), 1, "no staging folder stays behind");
        }
    }
}
