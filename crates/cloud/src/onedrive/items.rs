//! Graph's JSON, as far as it is needed.

use serde::Deserialize;
use serde::de::IgnoredAny;

use super::folders::RemoteFolder;
use crate::storage::{Change, ItemId, RemoteItem, StorageError, VersionTag};

/// A page of the list of changes. The last one has the `delta_link`.
#[derive(Deserialize)]
pub(super) struct DeltaPage {
    pub value: Vec<DriveItem>,
    #[serde(rename = "@odata.nextLink")]
    pub next_link: Option<String>,
    #[serde(rename = "@odata.deltaLink")]
    pub delta_link: Option<String>,
}

/// A page of the items in a folder. The last one has no `next_link`.
#[derive(Deserialize)]
pub(super) struct ChildrenPage {
    pub value: Vec<DriveItem>,
    #[serde(rename = "@odata.nextLink")]
    pub next_link: Option<String>,
}

/// A file or folder. A deleted one may come with only its id.
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct DriveItem {
    pub id: ItemId,
    name: Option<String>,
    e_tag: Option<VersionTag>,
    size: Option<u64>,
    /// Only files have it.
    file: Option<IgnoredAny>,
    /// Only folders have it.
    folder: Option<IgnoredAny>,
    /// Only items that are in another drive have it, such as a folder shared by somebody else.
    remote_item: Option<IgnoredAny>,
    /// Only deleted items have it.
    deleted: Option<IgnoredAny>,
    parent_reference: Option<ParentReference>,
}

#[derive(Deserialize)]
struct ParentReference {
    id: Option<ItemId>,
}

impl DriveItem {
    pub(super) fn version(&self) -> Result<VersionTag, StorageError> {
        self.e_tag.clone().ok_or_else(|| self.lacks("eTag"))
    }

    pub(super) fn into_remote_item(self) -> Result<RemoteItem, StorageError> {
        Ok(RemoteItem {
            version: self.version()?,
            size: self.size.ok_or_else(|| self.lacks("size"))?,
            name: self.name.clone().ok_or_else(|| self.lacks("name"))?,
            id: self.id,
        })
    }

    /// The folder this is, or `None` for a file and for a folder in another drive.
    pub(super) fn into_folder(self) -> Result<Option<RemoteFolder>, StorageError> {
        if self.folder.is_none() || self.remote_item.is_some() {
            return Ok(None);
        }
        let name = self.name.clone().ok_or_else(|| self.lacks("name"))?;
        Ok(Some(RemoteFolder { id: self.id, name }))
    }

    /// What an entry in the list of changes of `folder` means for its files. The list also has the
    /// folder itself and everything in its subfolders. `None` for a folder.
    pub(super) fn into_change(self, folder: &ItemId) -> Result<Option<Change>, StorageError> {
        if self.deleted.is_some() {
            // Its files must not be deleted here one by one because the whole folder is gone.
            if is_same(&self.id, folder) {
                return Err(StorageError::NotFound);
            }
            return Ok(Some(Change::Deleted(self.id)));
        }
        if self.file.is_none() {
            return Ok(None);
        }
        let parent = (self.parent_reference.as_ref()).and_then(|parent| parent.id.as_ref());
        // Not taken for a file elsewhere, or it would be deleted here.
        let parent = parent.ok_or_else(|| self.lacks("parentReference"))?;
        if !is_same(parent, folder) {
            // It may have been moved there from the folder.
            return Ok(Some(Change::Deleted(self.id)));
        }
        self.into_remote_item().map(Change::Present).map(Some)
    }

    fn lacks(&self, property: &str) -> StorageError {
        StorageError::Unavailable(format!("OneDrive sent {} without {property}", self.id.0))
    }
}

/// OneDrive does not always write an id in the same case.
fn is_same(a: &ItemId, b: &ItemId) -> bool {
    a.0.eq_ignore_ascii_case(&b.0)
}
