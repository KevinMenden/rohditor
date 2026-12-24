//! What this device remembers between two syncs of a folder.

use std::collections::BTreeMap;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use rohditor_sidecar::write_transactionally;
use serde::{Deserialize, Serialize};
use thiserror::Error;

use crate::storage::{Cursor, ItemId, VersionTag};

/// The state of one folder's sync, stored as JSON outside the folder.
///
/// It belongs to one cloud folder of one account, because to the state of another, every known file
/// would look deleted, so the sidecars on this device would be removed.
///
/// Files are known by their id in the cloud, so a renamed one stays the same file. Without its
/// state a folder still syncs and loses nothing, but photos that were edited on both sides
/// then get conflict copies, because the version both started from is unknown.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SyncState {
    /// The cloud folder's id, which no folder of another account has.
    pub(crate) cloud_folder: ItemId,
    /// When a sync last came to its end, in Unix seconds.
    pub(crate) last_success: Option<u64>,
    /// Where the last list of changes ended. `None` lists the whole folder.
    pub(crate) cursor: Option<Cursor>,
    /// The sidecars and conflict copies that are in the cloud.
    pub(crate) sidecars: BTreeMap<ItemId, SyncedSidecar>,
    /// The smart previews that are in the cloud, downloaded or not.
    pub(crate) previews: BTreeMap<ItemId, KnownPreview>,
    /// Counts the uses of smart previews, to tell which was used last.
    pub(crate) preview_uses: u64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct SyncedSidecar {
    pub(crate) name: String,
    pub(crate) version: VersionTag,
    /// The file as it was synced last: the base of the next merge.
    #[serde(with = "base64_bytes")]
    pub(crate) base: Vec<u8>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct KnownPreview {
    pub(crate) name: String,
    pub(crate) version: VersionTag,
    /// The size in the cloud, in bytes.
    pub(crate) size: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) downloaded: Option<DownloadedPreview>,
}

/// The copy of a smart preview on this device, which can be older than the one in the cloud.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct DownloadedPreview {
    pub(crate) version: VersionTag,
    pub(crate) size: u64,
    /// The value of [`SyncState::preview_uses`] when it was last used.
    pub(crate) last_use: u64,
}

#[derive(Debug, Error)]
pub enum StateError {
    #[error("could not access the sync state {path}: {source}")]
    Io {
        path: PathBuf,
        #[source]
        source: io::Error,
    },

    #[error("could not parse the sync state {path}: {source}")]
    Json {
        path: PathBuf,
        #[source]
        source: serde_json::Error,
    },
}

impl SyncState {
    /// The state of a folder that was never synced with `cloud_folder`.
    pub fn new(cloud_folder: ItemId) -> Self {
        Self {
            cloud_folder,
            last_success: None,
            cursor: None,
            sidecars: BTreeMap::new(),
            previews: BTreeMap::new(),
            preview_uses: 0,
        }
    }

    /// Load the state stored at `path`; a new one if there is no file, or one of another cloud
    /// folder.
    pub fn load(path: &Path, cloud_folder: ItemId) -> Result<Self, StateError> {
        let bytes = match fs::read(path) {
            Ok(bytes) => bytes,
            Err(error) if error.kind() == io::ErrorKind::NotFound => {
                return Ok(Self::new(cloud_folder));
            }
            Err(source) => {
                return Err(StateError::Io {
                    path: path.to_owned(),
                    source,
                });
            }
        };
        let stored: Self = serde_json::from_slice(&bytes).map_err(|source| StateError::Json {
            path: path.to_owned(),
            source,
        })?;
        Ok(if stored.cloud_folder == cloud_folder {
            stored
        } else {
            Self::new(cloud_folder)
        })
    }

    pub fn save(&self, path: &Path) -> Result<(), StateError> {
        let bytes = serde_json::to_vec(self).map_err(|source| StateError::Json {
            path: path.to_owned(),
            source,
        })?;
        write_transactionally(path, &bytes).map_err(|source| StateError::Io {
            path: path.to_owned(),
            source,
        })
    }

    /// When a sync last came to its end, in seconds since the Unix epoch. One that left files out
    /// counts too, but not one that failed or was cancelled.
    pub fn last_success(&self) -> Option<u64> {
        self.last_success
    }

    pub(crate) fn sidecar_named(&self, name: &str) -> Option<(&ItemId, &SyncedSidecar)> {
        self.sidecars.iter().find(|(_, synced)| synced.name == name)
    }
}

/// Bytes as a base64 string. A sidecar is text, but a damaged one need not be.
mod base64_bytes {
    use base64::Engine;
    use base64::engine::general_purpose::STANDARD;
    use serde::de::Error;
    use serde::{Deserialize, Deserializer, Serializer};

    pub(super) fn serialize<S: Serializer>(bytes: &[u8], serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(&STANDARD.encode(bytes))
    }

    pub(super) fn deserialize<'de, D: Deserializer<'de>>(
        deserializer: D,
    ) -> Result<Vec<u8>, D::Error> {
        let text = String::deserialize(deserializer)?;
        STANDARD.decode(text).map_err(D::Error::custom)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_state_is_only_loaded_for_its_own_cloud_folder() {
        let folder = tempfile::tempdir().unwrap();
        let path = folder.path().join("state.json");
        let (photos, other) = (ItemId("photos".to_owned()), ItemId("other".to_owned()));
        let mut state = SyncState::new(photos.clone());
        state.last_success = Some(10);
        state.save(&path).unwrap();
        assert_eq!(SyncState::load(&path, photos).unwrap(), state);
        assert_eq!(
            SyncState::load(&path, other.clone()).unwrap(),
            SyncState::new(other)
        );
    }
}
