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

use rohditor_core::{
    CpuPipeline, NOISE_ESTIMATOR_VERSION, NoiseProfile, OutputPolicy, RawCropPolicy, RenderOptions,
    estimate_noise_profile, noise_estimate_options,
};
use rohditor_edit::EditRecipe;
use rohditor_raw::{RawFileInfo, RawFrame, SourceIdentity};
use serde::{Deserialize, Serialize};

use rohditor_sidecar::write_transactionally;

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
        let inputs = KeyInputs::new(path, identity, noise_estimate_options(options));
        Some(NoiseCacheEntry {
            file: self.root.join(format!("{}.json", inputs.hash())),
            inputs,
        })
    }
}

/// The noise profile of a photo: the one in `cache`, or a new estimate, which goes into it. `None`
/// for a frame that is too small to profile, and when the estimate fails.
pub(crate) fn noise_profile(
    cache: Option<&NoiseCache>,
    pipeline: &CpuPipeline,
    source: &Path,
    frame: &RawFrame,
    options: RenderOptions,
) -> Option<NoiseProfile> {
    let entry = cache.and_then(|cache| cache.entry(source, &frame.info, options));
    if let Some(stored) = entry.as_ref().and_then(NoiseCacheEntry::load) {
        return stored;
    }
    let options = noise_estimate_options(options);
    match estimate_noise_profile(pipeline, frame, &EditRecipe::default(), options) {
        Ok(profile) => {
            if let Some(entry) = &entry {
                entry.store(profile.as_ref());
            }
            profile
        }
        Err(error) => {
            tracing::warn!(%error, "noise estimate failed; noise reduction stays off");
            None
        }
    }
}

/// One photo's stored estimate.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NoiseCacheEntry {
    file: PathBuf,
    /// What the estimate depends on; stored with it and compared on load, so a hash collision
    /// or a stray file is a miss.
    inputs: KeyInputs,
}

/// What an entry holds. `profile: None` records a frame too small to profile.
#[derive(Debug, Serialize, Deserialize)]
struct StoredEstimate {
    version: u32,
    inputs: KeyInputs,
    profile: Option<StoredProfile>,
}

#[derive(Debug, Serialize, Deserialize)]
struct StoredProfile {
    a: f32,
    b: f32,
    bins: usize,
    confident: bool,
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
        if stored.version != NOISE_ESTIMATOR_VERSION || stored.inputs != self.inputs {
            return None;
        }
        let Some(profile) = stored.profile else {
            return Some(None);
        };
        // `bins == 0` is valid: the flat fallback (`a == 0`). Only the variances are checked.
        let valid = |value: f32| value.is_finite() && value >= 0.0;
        if !valid(profile.a) || !valid(profile.b) {
            tracing::debug!(file = %self.file.display(), "noise estimate holds invalid values");
            return None;
        }
        Some(Some(NoiseProfile {
            a: profile.a,
            b: profile.b,
            bins: profile.bins,
            confident: profile.confident,
        }))
    }

    /// Store `profile`, replacing what was there. A failure only costs a later estimate, so it
    /// is logged, not returned.
    pub fn store(&self, profile: Option<&NoiseProfile>) {
        let stored = StoredEstimate {
            version: NOISE_ESTIMATOR_VERSION,
            inputs: self.inputs.clone(),
            profile: profile.map(|profile| StoredProfile {
                a: profile.a,
                b: profile.b,
                bins: profile.bins,
                confident: profile.confident,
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

/// Everything an estimate depends on, in a form that is stable across builds.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct KeyInputs {
    path: String,
    identity: SourceIdentity,
    raw_crop_policy: String,
    demosaic: String,
    output_policy: String,
}

impl KeyInputs {
    fn new(path: &Path, identity: SourceIdentity, options: RenderOptions) -> Self {
        // Destructured so that a new option fails to compile here until it is decided whether
        // it belongs in the key. All three are passed to `prepare_export_source`, which the
        // estimate runs on.
        let RenderOptions {
            raw_crop_policy,
            demosaic,
            output_policy,
        } = options;
        Self {
            path: path.to_string_lossy().into_owned(),
            identity,
            raw_crop_policy: match raw_crop_policy {
                RawCropPolicy::ActiveArea => "active-area",
                RawCropPolicy::Recommended => "recommended",
            }
            .to_owned(),
            demosaic: demosaic.stable_name().to_owned(),
            output_policy: match output_policy {
                OutputPolicy::ClipToSrgb => "clip-to-srgb",
                OutputPolicy::ChromaCompressToSrgb => "chroma-compress-to-srgb",
            }
            .to_owned(),
        }
    }

    /// A filename-safe hash of the inputs and [`NOISE_ESTIMATOR_VERSION`] (FNV-1a, so it is the
    /// same in every build).
    fn hash(&self) -> String {
        let mut hash = 0xcbf2_9ce4_8422_2325_u64;
        let mut add = |bytes: &[u8]| {
            for byte in bytes {
                hash ^= u64::from(*byte);
                hash = hash.wrapping_mul(0x0100_0000_01b3);
            }
            // Separator, so adjacent fields cannot run into each other.
            hash ^= 0xff;
            hash = hash.wrapping_mul(0x0100_0000_01b3);
        };
        add(b"rohditor-noise-estimate");
        add(&NOISE_ESTIMATOR_VERSION.to_le_bytes());
        add(self.path.as_bytes());
        add(&self.identity.size_bytes.to_le_bytes());
        for value in [
            self.identity.modified_unix_nanos,
            self.identity.filesystem_device.map(u128::from),
            self.identity.filesystem_inode.map(u128::from),
        ] {
            match value {
                Some(value) => {
                    add(&[1]);
                    add(&value.to_le_bytes());
                }
                None => add(&[0]),
            }
        }
        add(self.raw_crop_policy.as_bytes());
        add(self.demosaic.as_bytes());
        add(self.output_policy.as_bytes());
        format!("{hash:016x}")
    }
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
            confident: false,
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
            confident: true,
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
        let stale = stored_json(&entry, NOISE_ESTIMATOR_VERSION + 1, PROFILE_JSON);
        write_transactionally(&entry.file, stale.as_bytes()).expect("write");
        assert_eq!(entry.load(), None);
        write_transactionally(&entry.file, b"{not json").expect("write");
        assert_eq!(entry.load(), None);
        drop(fs::remove_dir_all(root));
    }

    const PROFILE_JSON: &str = r#"{"a":1.0,"b":1.0,"bins":3,"confident":true}"#;

    /// An entry file for `entry`'s own inputs, with the given version and profile JSON.
    fn stored_json(entry: &NoiseCacheEntry, version: u32, profile: &str) -> String {
        let inputs = serde_json::to_string(&entry.inputs).expect("inputs");
        format!(r#"{{"version":{version},"inputs":{inputs},"profile":{profile}}}"#)
    }

    fn entry_in(root: &Path) -> NoiseCacheEntry {
        NoiseCache::new(root)
            .entry(
                Path::new("/photos/a.ARW"),
                &info(7),
                options(DemosaicAlgorithm::Rcd),
            )
            .expect("identity is known")
    }

    #[test]
    fn an_entry_stored_for_another_path_or_identity_misses() {
        let root = scratch("collision");
        let entry = entry_in(&root);
        write_transactionally(
            &entry.file,
            stored_json(&entry, NOISE_ESTIMATOR_VERSION, PROFILE_JSON).as_bytes(),
        )
        .expect("write");
        assert!(entry.load().is_some(), "the matching file is a hit");

        // The same file name (a hash collision) holding another photo's estimate.
        let cache = NoiseCache::new(&root);
        let others = [
            cache.entry(
                Path::new("/photos/b.ARW"),
                &info(7),
                options(DemosaicAlgorithm::Rcd),
            ),
            cache.entry(
                Path::new("/photos/a.ARW"),
                &info(8),
                options(DemosaicAlgorithm::Rcd),
            ),
            cache.entry(
                Path::new("/photos/a.ARW"),
                &info(7),
                options(DemosaicAlgorithm::Amaze),
            ),
        ];
        for other in others {
            let other = NoiseCacheEntry {
                file: entry.file.clone(),
                ..other.expect("identity is known")
            };
            assert_eq!(other.load(), None);
        }
        drop(fs::remove_dir_all(root));
    }

    #[test]
    fn invalid_stored_values_miss_but_the_flat_fallback_is_valid() {
        let root = scratch("invalid");
        let entry = entry_in(&root);
        let load = |profile: &str| {
            write_transactionally(
                &entry.file,
                stored_json(&entry, NOISE_ESTIMATOR_VERSION, profile).as_bytes(),
            )
            .expect("write");
            entry.load()
        };
        for bad in [
            r#"{"a":-1.0,"b":1.0,"bins":3,"confident":true}"#,
            r#"{"a":1.0,"b":-1e-9,"bins":3,"confident":true}"#,
            r#"{"a":1.0,"b":1e40,"bins":3,"confident":true}"#,
        ] {
            assert_eq!(load(bad), None, "{bad}");
        }
        // Not valid JSON numbers, but a hand edit could still try them.
        for bad in [
            r#"{"a":NaN,"b":1.0,"bins":3,"confident":true}"#,
            r#"{"a":null,"b":1.0,"bins":3,"confident":true}"#,
        ] {
            assert_eq!(load(bad), None, "{bad}");
        }
        // The flat fallback: bins 0 and a 0.
        assert_eq!(
            load(r#"{"a":0.0,"b":2e-4,"bins":0,"confident":true}"#),
            Some(Some(NoiseProfile {
                a: 0.0,
                b: 2e-4,
                bins: 0,
                confident: true,
            }))
        );
        drop(fs::remove_dir_all(root));
    }

    #[test]
    fn the_key_of_a_fixed_input_is_pinned() {
        let inputs = KeyInputs::new(
            Path::new("/photos/a.ARW"),
            SourceIdentity {
                size_bytes: 1234,
                modified_unix_nanos: Some(7),
                filesystem_device: Some(1),
                filesystem_inode: Some(2),
            },
            options(DemosaicAlgorithm::Rcd),
        );
        // Changing this changes where every estimate is stored: bump NOISE_ESTIMATOR_VERSION
        // or accept the re-estimate on purpose.
        assert_eq!(inputs.hash(), "3c6aee64d2f2fde4");
    }
}
