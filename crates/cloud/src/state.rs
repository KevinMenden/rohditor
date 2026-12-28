//! What this device remembers between two syncs of a folder.

use std::collections::BTreeMap;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use rohditor_sidecar::write_transactionally;
use serde::{Deserialize, Serialize};
use thiserror::Error;

use crate::storage::{Cursor, ItemId, VersionTag};
use crate::sync::FolderTree;

/// The state of one folder's sync, stored as JSON outside the folder.
///
/// It belongs to one cloud folder of one account. Start with a new one when either changes: to the old
/// state, every file of the other folder would look new and every known one deleted, so the
/// sidecars on this device would be removed.
///
/// Files are known by their id in the cloud, so a renamed or moved one stays the same file. Their
/// `path` is the one they have in the folder, with `/` between the names. Without its
/// state a folder still syncs and loses nothing, but photos that were edited on both sides
/// then get conflict copies, because the version both started from is unknown.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct SyncState {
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
    /// The subfolders that are in the cloud, as the list that ended at the cursor left them.
    #[serde(default)]
    pub(crate) folders: FolderTree,
    /// Whether the cursor is from a sync that followed subfolders. An older one skipped what was in
    /// them, so the folder has to be listed again.
    #[serde(default)]
    pub(crate) lists_folders: bool,
    /// The shared LUTs that are in the cloud, downloaded or not.
    #[serde(default)]
    pub(crate) luts: BTreeMap<ItemId, KnownLut>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct SyncedSidecar {
    #[serde(alias = "name")]
    pub(crate) path: String,
    /// The folder it is in; `None` for the main folder.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) folder: Option<ItemId>,
    pub(crate) version: VersionTag,
    /// The file as it was synced last: the base of the next merge.
    #[serde(with = "base64_bytes")]
    pub(crate) base: Vec<u8>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct KnownPreview {
    #[serde(alias = "name")]
    pub(crate) path: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) folder: Option<ItemId>,
    pub(crate) version: VersionTag,
    /// The size in the cloud, in bytes.
    pub(crate) size: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) downloaded: Option<DownloadedPreview>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct KnownLut {
    #[serde(alias = "name")]
    pub(crate) path: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) folder: Option<ItemId>,
    pub(crate) version: VersionTag,
    /// The version that is on this device, if there is one.
    pub(crate) downloaded: Option<VersionTag>,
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
    /// Load the state stored at `path`; the default one, of a folder never synced, if there is no
    /// file.
    pub fn load(path: &Path) -> Result<Self, StateError> {
        let bytes = match fs::read(path) {
            Ok(bytes) => bytes,
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(Self::default()),
            Err(source) => {
                return Err(StateError::Io {
                    path: path.to_owned(),
                    source,
                });
            }
        };
        serde_json::from_slice(&bytes).map_err(|source| StateError::Json {
            path: path.to_owned(),
            source,
        })
    }

    /// The paths of the smart previews that are in the cloud, also of those on this device.
    pub fn previews(&self) -> impl Iterator<Item = &str> {
        self.previews.values().map(|known| known.path.as_str())
    }

    /// Note that a downloaded smart preview is used now, so that others make room first.
    pub(crate) fn note_use(&mut self, preview: &ItemId) {
        self.preview_uses += 1;
        let known = self.previews.get_mut(preview);
        if let Some(downloaded) = known.and_then(|known| known.downloaded.as_mut()) {
            downloaded.last_use = self.preview_uses;
        }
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

    pub(crate) fn sidecar_at(&self, path: &str) -> Option<(&ItemId, &SyncedSidecar)> {
        self.sidecars.iter().find(|(_, synced)| synced.path == path)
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
