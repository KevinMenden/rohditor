//! What a cloud provider has to offer.

use serde::{Deserialize, Serialize};
use thiserror::Error;

/// One folder in the cloud with all its subfolders, here called the main folder. Sync reads several
/// files at once, so a provider is [`Sync`].
pub trait CloudStorage: Sync {
    /// What changed since `cursor`, or every file and folder in the main folder without one. Fails
    /// with [`StorageError::CursorRejected`] when the provider no longer knows the cursor.
    ///
    /// The list since a cursor may leave out the files of a folder that was renamed, moved or
    /// deleted, and name only the folder.
    fn changes(&self, cursor: Option<&Cursor>) -> Result<ChangeList, StorageError>;

    /// A file's contents and version. If the file changes meanwhile, the version must be the older
    /// one, so that a write based on these contents fails.
    fn read(&self, id: &ItemId) -> Result<RemoteFile, StorageError>;

    /// Write a new file at `path` in the main folder, with `/` between the names, and create the
    /// folders on the way that are missing. Fails with [`StorageError::NameTaken`] if there is a
    /// file at this path.
    fn create(&self, path: &str, contents: &[u8]) -> Result<RemoteItem, StorageError>;

    /// Replace a file's contents if its version is still `expected`, and return the new version.
    /// Fails with [`StorageError::PreconditionFailed`] if it is not.
    fn replace(
        &self,
        id: &ItemId,
        expected: &VersionTag,
        contents: &[u8],
    ) -> Result<VersionTag, StorageError>;

    /// Delete a file if its version is still `expected`. Fails with
    /// [`StorageError::PreconditionFailed`] if it is not.
    fn delete(&self, id: &ItemId, expected: &VersionTag) -> Result<(), StorageError>;
}

/// The provider's name for a file, which stays when the file is renamed.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct ItemId(pub String);

/// Tells one version of a file's contents from the others.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(transparent)]
pub struct VersionTag(pub String);

/// The provider's mark of a point in time, to ask what changed since.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(transparent)]
pub struct Cursor(pub String);

/// A file in the main folder or one of its subfolders.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RemoteItem {
    pub id: ItemId,
    /// The folder the file is in; `None` for the main folder itself.
    pub parent: Option<ItemId>,
    pub name: String,
    pub version: VersionTag,
    /// In bytes.
    pub size: u64,
}

/// A subfolder of the main folder, at any depth.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FolderItem {
    pub id: ItemId,
    /// The folder it is in; `None` for the main folder.
    pub parent: Option<ItemId>,
    pub name: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Change {
    /// The file is new, or it was changed, renamed or moved.
    File(RemoteItem),
    /// The folder is new, or it was renamed or moved. One whose parent is not in the main folder
    /// was moved out of it.
    Folder(FolderItem),
    /// The file or folder was deleted or moved away.
    Deleted(ItemId),
}

impl Change {
    pub fn id(&self) -> &ItemId {
        match self {
            Self::File(item) => &item.id,
            Self::Folder(folder) => &folder.id,
            Self::Deleted(id) => id,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChangeList {
    /// In the order they happened. A file may appear more than once; its last change counts.
    pub changes: Vec<Change>,
    /// Asks for what comes after these changes.
    pub cursor: Cursor,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RemoteFile {
    pub contents: Vec<u8>,
    pub version: VersionTag,
    /// The folder the file is in; `None` for the main folder.
    pub parent: Option<ItemId>,
}

#[derive(Debug, Error)]
pub enum StorageError {
    #[error("the cloud storage no longer knows where the last sync ended")]
    CursorRejected,

    #[error("the file was changed in the cloud in the meantime")]
    PreconditionFailed,

    #[error("the cloud folder already has a file at this path")]
    NameTaken {
        /// The file that is at the path.
        id: ItemId,
    },

    #[error("the file or folder is no longer in the cloud")]
    NotFound,

    /// The provider does not accept the sign-in, so nothing works until the user signs in again.
    #[error("the sign-in to the cloud storage is no longer valid")]
    SignInRequired,

    /// Anything that may work later, such as when the device is offline.
    #[error("the cloud storage is not available: {0}")]
    Unavailable(String),
}
