//! Finding the folder to sync, before there is an [`OneDrive`](super::OneDrive) for it.

use ureq::http::Method;

use super::http::{Call, Http};
use super::items::{ChildrenPage, DriveItem};
use super::{GRAPH, TokenProvider};
use crate::storage::{ItemId, StorageError};

/// What a list needs of each item, in pages as long as OneDrive allows: files come along, because
/// it cannot leave them out.
const CHILDREN_QUERY: &str = "$select=id,name,folder,remoteItem&$top=1000";

/// The folders in the user's own OneDrive, for a folder picker. Calls block, as those of
/// [`OneDrive`](super::OneDrive) do.
pub struct OneDriveFolders {
    pub(super) http: Http,
    /// Where Graph is; a local server in tests.
    pub(super) graph: String,
}

/// A folder in the cloud.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RemoteFolder {
    /// The folder's real id, as [`OneDrive::new`](super::OneDrive::new) needs it.
    pub id: ItemId,
    pub name: String,
}

impl OneDriveFolders {
    pub fn new(token: TokenProvider) -> Self {
        Self {
            http: Http::new(token),
            graph: GRAPH.to_owned(),
        }
    }

    /// The real id of the top folder, which holds all others.
    pub fn root(&self) -> Result<ItemId, StorageError> {
        let url = format!("{}/me/drive/root?$select=id", self.graph);
        let root: DriveItem = self.http.send(&Call::new(Method::GET, &url))?.json()?;
        Ok(root.id)
    }

    /// The folders directly in `folder`, by name. Folders that somebody else shares are left out,
    /// because they are in another drive, where [`OneDrive`](super::OneDrive) does not reach.
    pub fn subfolders(&self, folder: &ItemId) -> Result<Vec<RemoteFolder>, StorageError> {
        let mut next = Some(format!(
            "{}/me/drive/items/{}/children?{CHILDREN_QUERY}",
            self.graph, folder.0
        ));
        let mut folders = Vec::new();
        while let Some(url) = next {
            let page: ChildrenPage = self.http.send(&Call::new(Method::GET, &url))?.json()?;
            for item in page.value {
                folders.extend(item.into_folder()?);
            }
            next = page.next_link;
        }
        folders.sort_by_cached_key(|folder| folder.name.to_lowercase());
        Ok(folders)
    }
}
