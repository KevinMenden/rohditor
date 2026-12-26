//! The fitted **Camera looks** of photos, kept between runs.
//!
//! A fit renders the photo and decodes its embedded JPEG, and changes the picture when it
//! arrives. It only depends on the file and the camera profile, so it is stored once for each in
//! the cache directory. A photo whose look is stored opens with it at once.
//!
//! An entry is found by the file's path and identity, the camera profile and
//! [`CAMERA_LOOK_VERSION`]. That a photo cannot be fitted is stored too. The files are those of
//! `photo_cache`.

use std::path::{Path, PathBuf};

use rohditor_core::{CAMERA_LOOK_VERSION, CameraLook};
use rohditor_edit::{CameraProfileSelection, CameraTone};
use rohditor_look::ToneFit;
use rohditor_raw::{RawFileInfo, SourceIdentity};
use serde::{Deserialize, Serialize};

use crate::photo_cache::{self, KeyHash};

/// The folder of stored camera looks.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CameraLookCache {
    root: PathBuf,
}

impl CameraLookCache {
    #[must_use]
    pub fn new(root: impl Into<PathBuf>) -> Self {
        Self { root: root.into() }
    }

    /// Where the look of `path`, fitted with `camera_profile`, is stored. `None` when the file's
    /// identity is unknown, so a changed file could not be told apart.
    #[must_use]
    pub fn entry(
        &self,
        path: &Path,
        info: &RawFileInfo,
        camera_profile: &CameraProfileSelection,
    ) -> Option<CameraLookCacheEntry> {
        let inputs = KeyInputs {
            path: path.to_string_lossy().into_owned(),
            identity: info.source_identity?,
            camera_profile: profile_name(camera_profile),
        };
        Some(CameraLookCacheEntry {
            file: self.root.join(format!("{}.json", inputs.hash())),
            inputs,
        })
    }
}

/// One photo's stored look.
#[derive(Debug, Clone, PartialEq)]
pub struct CameraLookCacheEntry {
    file: PathBuf,
    inputs: KeyInputs,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
struct KeyInputs {
    path: String,
    identity: SourceIdentity,
    /// See [`profile_name`].
    camera_profile: String,
}

/// Names a camera profile by the digest of its DCP file. The profile itself can hold tables of
/// several megabytes, too much to store and compare with every photo.
fn profile_name(selection: &CameraProfileSelection) -> String {
    match selection {
        CameraProfileSelection::Automatic => "automatic".to_owned(),
        CameraProfileSelection::Matrix(profile) => {
            format!("dcp-{}-{}", profile.format_version, profile.source_sha256)
        }
    }
}

impl KeyInputs {
    fn hash(&self) -> String {
        let mut hash = KeyHash::new("rohditor-camera-look", CAMERA_LOOK_VERSION);
        hash.add(self.path.as_bytes());
        hash.add_identity(&self.identity);
        hash.add(self.camera_profile.as_bytes());
        hash.finish()
    }
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
enum StoredLook {
    Fitted {
        tone: CameraTone,
        distribution_error: f32,
    },
    /// Why this photo cannot be fitted, for the user.
    Refused(String),
}

impl CameraLookCacheEntry {
    /// The stored outcome of the fit, with the reason when the photo cannot be fitted. `None`
    /// when it has to be fitted.
    #[must_use]
    pub fn load(&self) -> Option<Result<CameraLook, String>> {
        match photo_cache::load(&self.file, CAMERA_LOOK_VERSION, &self.inputs)? {
            StoredLook::Fitted {
                tone,
                distribution_error,
            } => {
                if let Err(error) = tone.validate() {
                    tracing::debug!(%error, file = %self.file.display(), "stored camera look invalid");
                    return None;
                }
                Some(Ok(CameraLook {
                    tone: ToneFit {
                        tone,
                        distribution_error,
                    },
                }))
            }
            StoredLook::Refused(reason) => Some(Err(reason)),
        }
    }

    /// Store the outcome of a fit: the look, or why this photo cannot have one.
    pub fn store(&self, outcome: Result<&CameraLook, &str>) {
        let stored = match outcome {
            Ok(look) => StoredLook::Fitted {
                tone: look.tone.tone.clone(),
                distribution_error: look.tone.distribution_error,
            },
            Err(reason) => StoredLook::Refused(reason.to_owned()),
        };
        photo_cache::store(&self.file, CAMERA_LOOK_VERSION, &self.inputs, stored);
    }
}

#[cfg(test)]
mod tests {
    use std::fs;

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

    fn look() -> CameraLook {
        CameraLook {
            tone: ToneFit {
                tone: CameraTone {
                    knots: vec![[0.0, 0.0], [0.3, 0.123_456_79], [1.0, 1.0]],
                },
                distribution_error: 0.012_345_678,
            },
        }
    }

    #[test]
    fn an_outcome_is_found_again_for_the_same_file_and_profile_only() {
        let root = tempfile::tempdir().expect("folder");
        let cache = CameraLookCache::new(root.path());
        let (path, automatic) = (
            Path::new("/photos/a.ARW"),
            CameraProfileSelection::Automatic,
        );
        let entry = |path: &Path, modified, profile: &CameraProfileSelection| {
            cache
                .entry(path, &info(modified), profile)
                .expect("identity is known")
        };
        let stored = entry(path, 7, &automatic);
        assert_eq!(stored.load(), None);

        stored.store(Ok(&look()));
        assert_eq!(entry(path, 7, &automatic).load(), Some(Ok(look())));
        stored.store(Err("too small"));
        assert_eq!(
            entry(path, 7, &automatic).load(),
            Some(Err("too small".to_owned()))
        );

        let [first, second] = ['a', 'b'].map(|digest| {
            CameraProfileSelection::Matrix(crate::preview_cache::test_support::camera_profile(
                0.0, digest,
            ))
        });
        entry(path, 7, &first).store(Ok(&look()));
        assert_eq!(entry(path, 7, &first).load(), Some(Ok(look())));
        for other in [
            entry(path, 8, &automatic),
            entry(Path::new("/photos/b.ARW"), 7, &automatic),
            entry(path, 7, &second),
        ] {
            assert_eq!(other.load(), None);
        }

        // An unknown identity is never cached.
        let mut unknown = info(7);
        unknown.source_identity = None;
        assert_eq!(cache.entry(path, &unknown, &automatic), None);
    }

    #[test]
    fn another_version_other_inputs_or_an_unusable_file_miss() {
        let root = tempfile::tempdir().expect("folder");
        let cache = CameraLookCache::new(root.path());
        let entry = cache
            .entry(
                Path::new("/photos/a.ARW"),
                &info(7),
                &CameraProfileSelection::Automatic,
            )
            .expect("identity is known");
        entry.store(Ok(&look()));
        let current = fs::read_to_string(&entry.file).expect("stored");
        let load = |text: &str| {
            fs::write(&entry.file, text).expect("write");
            entry.load()
        };
        assert_eq!(load(&current), Some(Ok(look())));

        let version = |version: u32| format!(r#""version":{version}"#);
        for (from, to) in [
            (
                version(CAMERA_LOOK_VERSION),
                version(CAMERA_LOOK_VERSION + 1),
            ),
            // A hash collision: another photo's look under this name.
            ("a.ARW".to_owned(), "b.ARW".to_owned()),
            // A tone that does not end in white.
            ("[1.0,1.0]".to_owned(), "[0.9,1.0]".to_owned()),
            ("{".to_owned(), String::new()),
        ] {
            assert!(current.contains(&from), "{from} in {current}");
            assert_eq!(load(&current.replace(&from, &to)), None, "{to}");
        }
    }
}
