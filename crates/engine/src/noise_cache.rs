//! The noise estimates of photos, kept between runs.
//!
//! Profiling a photo's noise costs a full-resolution demosaic, and a photo without saved edits
//! needs it on every open (its default noise reduction follows from it) and in every batch
//! export. The estimate only depends on the file and the options it is profiled with, so it is
//! stored once per file in the cache directory, one small JSON file each.
//!
//! An entry is found by the file's path and identity (size, modification time, device and
//! inode), the profiling options and [`NOISE_ESTIMATOR_VERSION`]. A changed file or estimator
//! misses and is estimated again; entries nobody reads any more are left for the user's cache
//! cleanup, like the thumbnails.

use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use rohditor_core::{NOISE_ESTIMATOR_VERSION, NoiseProfile, RenderOptions, noise_estimate_options};
use rohditor_raw::{RawFileInfo, SourceIdentity};
use serde::{Deserialize, Serialize};

use crate::storage::write_transactionally;

/// The folder of stored noise estimates.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NoiseCache {
    root: PathBuf,
}

impl NoiseCache {
    #[must_use]
    pub fn new(root: impl Into<PathBuf>) -> Self {
        Self { root: root.into() }
    }

    /// Where the estimate of `path`, developed with `options`, is stored. `None` when the file's
    /// identity is unknown, so a changed file could not be told apart.
    #[must_use]
    pub fn entry(
        &self,
        path: &Path,
        info: &RawFileInfo,
        options: RenderOptions,
    ) -> Option<NoiseCacheEntry> {
        let identity = info.source_identity?;
        let key = cache_key(path, identity, noise_estimate_options(options));
        Some(NoiseCacheEntry {
            file: self.root.join(format!("{key}.json")),
        })
    }
}

/// One photo's stored estimate.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NoiseCacheEntry {
    file: PathBuf,
}

/// What an entry holds. `profile: None` records a frame too small to profile.
#[derive(Debug, Serialize, Deserialize)]
struct StoredEstimate {
    version: u32,
    profile: Option<StoredProfile>,
}

#[derive(Debug, Serialize, Deserialize)]
struct StoredProfile {
    a: f32,
    b: f32,
    bins: usize,
}

impl NoiseCacheEntry {
    /// The stored estimate: `None` when there is none (or it cannot be read), `Some(None)` when
    /// the frame was too small to profile.
    #[must_use]
    pub fn load(&self) -> Option<Option<NoiseProfile>> {
        let bytes = match fs::read(&self.file) {
            Ok(bytes) => bytes,
            Err(error) if error.kind() == io::ErrorKind::NotFound => return None,
            Err(error) => {
                tracing::debug!(%error, file = %self.file.display(), "noise estimate unreadable");
                return None;
            }
        };
        let stored: StoredEstimate = serde_json::from_slice(&bytes)
            .inspect_err(|error| {
                tracing::debug!(%error, file = %self.file.display(), "noise estimate corrupt");
            })
            .ok()?;
        if stored.version != NOISE_ESTIMATOR_VERSION {
            return None;
        }
        Some(stored.profile.map(|profile| NoiseProfile {
            a: profile.a,
            b: profile.b,
            bins: profile.bins,
        }))
    }

    /// Store `profile`, replacing what was there. A failure only costs a later estimate, so it
    /// is logged, not returned.
    pub fn store(&self, profile: Option<&NoiseProfile>) {
        let stored = StoredEstimate {
            version: NOISE_ESTIMATOR_VERSION,
            profile: profile.map(|profile| StoredProfile {
                a: profile.a,
                b: profile.b,
                bins: profile.bins,
            }),
        };
        let result = serde_json::to_vec(&stored)
            .map_err(io::Error::other)
            .and_then(|bytes| write_transactionally(&self.file, &bytes));
        if let Err(error) = result {
            tracing::warn!(%error, file = %self.file.display(), "could not store the noise estimate");
        }
    }
}

/// A stable, filename-safe hash of everything the estimate depends on (FNV-1a, so it is the same
/// in every build).
fn cache_key(path: &Path, identity: SourceIdentity, options: RenderOptions) -> String {
    let mut hash = 0xcbf2_9ce4_8422_2325_u64;
    let mut add = |bytes: &[u8]| {
        for byte in bytes {
            hash ^= u64::from(*byte);
            hash = hash.wrapping_mul(0x0100_0000_01b3);
        }
    };
    add(b"rohditor-noise-estimate\0");
    add(&NOISE_ESTIMATOR_VERSION.to_le_bytes());
    add(path.to_string_lossy().as_bytes());
    add(&[0]);
    add(&identity.size_bytes.to_le_bytes());
    for value in [
        identity.modified_unix_nanos,
        identity.filesystem_device.map(u128::from),
        identity.filesystem_inode.map(u128::from),
    ] {
        match value {
            Some(value) => {
                add(&[1]);
                add(&value.to_le_bytes());
            }
            None => add(&[0]),
        }
    }
    // A changed option only makes a miss, so its debug form is precise enough.
    add(format!("{options:?}").as_bytes());
    format!("{hash:016x}")
}

#[cfg(test)]
mod tests {
    use rohditor_demosaic::DemosaicAlgorithm;

    use super::*;

    fn info(modified: u128) -> RawFileInfo {
        let mut info = crate::coordinator::fake_frame().info;
        info.source_identity = Some(SourceIdentity {
            size_bytes: 1234,
            modified_unix_nanos: Some(modified),
            filesystem_device: Some(1),
            filesystem_inode: Some(2),
        });
        info
    }

    fn options(demosaic: DemosaicAlgorithm) -> RenderOptions {
        RenderOptions {
            demosaic,
            ..RenderOptions::default()
        }
    }

    fn scratch(name: &str) -> PathBuf {
        let root = std::env::temp_dir().join(format!(
            "rohditor-noise-cache-{name}-{}",
            std::process::id()
        ));
        drop(fs::remove_dir_all(&root));
        root
    }

    #[test]
    fn a_stored_estimate_is_found_again_for_the_same_file_and_options() {
        let root = scratch("round-trip");
        let cache = NoiseCache::new(&root);
        let path = Path::new("/photos/a.ARW");
        let entry = cache
            .entry(path, &info(7), options(DemosaicAlgorithm::Rcd))
            .expect("identity is known");
        assert_eq!(entry.load(), None);

        let profile = NoiseProfile {
            a: 1.25e-5,
            b: 3.5e-7,
            bins: 14,
        };
        entry.store(Some(&profile));
        let again = cache
            .entry(path, &info(7), options(DemosaicAlgorithm::Rcd))
            .expect("identity is known");
        assert_eq!(again.load(), Some(Some(profile)));

        // Too small to profile is an answer too.
        entry.store(None);
        assert_eq!(again.load(), Some(None));
        drop(fs::remove_dir_all(root));
    }

    #[test]
    fn another_file_version_demosaic_or_path_misses() {
        let root = scratch("misses");
        let cache = NoiseCache::new(&root);
        let path = Path::new("/photos/a.ARW");
        let profile = NoiseProfile {
            a: 1.0e-5,
            b: 1.0e-7,
            bins: 9,
        };
        cache
            .entry(path, &info(7), options(DemosaicAlgorithm::Rcd))
            .expect("identity is known")
            .store(Some(&profile));

        let misses = [
            cache.entry(path, &info(8), options(DemosaicAlgorithm::Rcd)),
            cache.entry(path, &info(7), options(DemosaicAlgorithm::Amaze)),
            cache.entry(
                Path::new("/photos/b.ARW"),
                &info(7),
                options(DemosaicAlgorithm::Rcd),
            ),
        ];
        for entry in misses {
            assert_eq!(entry.expect("identity is known").load(), None);
        }

        // The neural demosaic is profiled through its classic stand-in, so it shares the entry.
        let neural = cache.entry(path, &info(7), options(DemosaicAlgorithm::Neural));
        let stand_in = cache.entry(
            path,
            &info(7),
            options(rohditor_core::NEURAL_FALLBACK_DEMOSAIC),
        );
        assert_eq!(neural, stand_in);

        // An unknown identity is never cached.
        let mut unknown = info(7);
        unknown.source_identity = None;
        assert_eq!(
            cache.entry(path, &unknown, options(DemosaicAlgorithm::Rcd)),
            None
        );
        drop(fs::remove_dir_all(root));
    }

    #[test]
    fn an_old_estimator_version_or_a_corrupt_file_misses() {
        let root = scratch("stale");
        let cache = NoiseCache::new(&root);
        let entry = cache
            .entry(
                Path::new("/photos/a.ARW"),
                &info(7),
                options(DemosaicAlgorithm::Rcd),
            )
            .expect("identity is known");
        let stale = format!(
            r#"{{"version":{},"profile":{{"a":1.0,"b":1.0,"bins":3}}}}"#,
            NOISE_ESTIMATOR_VERSION + 1
        );
        write_transactionally(&entry.file, stale.as_bytes()).expect("write");
        assert_eq!(entry.load(), None);
        write_transactionally(&entry.file, b"{not json").expect("write");
        assert_eq!(entry.load(), None);
        drop(fs::remove_dir_all(root));
    }
}
