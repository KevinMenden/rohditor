//! **Sync**: keeping a folder of **Sidecars**, **Smart previews** and **Shared LUTs** on this device
//! the same as a folder in the cloud, with all its subfolders.
//!
//! A provider implements [`CloudStorage`]: list what changed, read a file, and write one only if
//! nobody else has in the meantime. [`OneDrive`] is one, and [`MemoryStorage`] is one for tests.
//! [`SyncFolder`] does the rest, whatever the provider:
//!
//! - Sidecars go both ways. One that was edited on two devices is merged, with the version both
//!   started from as the base, which [`SyncState`] keeps. When the edits conflict, the losing file
//!   stays beside the winner as a **Conflict copy**, so no edit is lost.
//! - Smart previews are only downloaded, into a cache with a size limit.
//! - Shared LUTs are only downloaded too, all of them, because there are few.
//!
//! Folders have the same names on the device as in the cloud. A folder that is renamed or moved
//! takes its files along, also edits that are not in the cloud yet.
//!
//! There is no list of changes waiting to be uploaded that could get lost: a sidecar waits as long
//! as it differs from the version synced last ([`SyncFolder::pending`]), however it was changed and
//! however long the device was offline. An interrupted sync can always be repeated.

#![cfg_attr(test, allow(clippy::unwrap_used))]

mod file_kind;
mod memory;
mod onedrive;
mod state;
mod storage;
mod sync;
#[cfg(test)]
mod tests;

pub use memory::MemoryStorage;
pub use onedrive::{OneDrive, OneDriveFolders, RemoteFolder, TokenProvider};
pub use state::{StateError, SyncState};
pub use storage::{
    Change, ChangeList, CloudStorage, Cursor, FolderItem, ItemId, RemoteFile, RemoteItem,
    StorageError, VersionTag,
};
pub use sync::{SkipReason, Skipped, SyncError, SyncFolder, SyncReport};
