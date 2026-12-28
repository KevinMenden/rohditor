//! OneDrive as a [`CloudStorage`], through Microsoft Graph.
//!
//! - A file's version is its `eTag`. It also changes with the metadata, for example with a rename,
//!   which costs an unneeded download but loses nothing. The `cTag`, which stands for the contents
//!   alone, is missing from some lists of changes.
//! - The cursor is the `@odata.deltaLink` of the last list of changes.
//! - Calls block, and wait when OneDrive asks to slow down.

mod folders;
mod http;
mod items;
#[cfg(test)]
mod tests;
mod upload;

use percent_encoding::{AsciiSet, NON_ALPHANUMERIC, utf8_percent_encode};
use ureq::http::{Method, StatusCode};

use crate::storage::{
    ChangeList, CloudStorage, Cursor, ItemId, RemoteFile, RemoteItem, StorageError, VersionTag,
};
pub use folders::{OneDriveFolders, RemoteFolder};
use http::{Call, Http, Reply};
use items::{DeltaPage, DriveItem};

const GRAPH: &str = "https://graph.microsoft.com/v1.0";

/// What a file name keeps in a URL: the characters that never need escaping.
const ESCAPED: &AsciiSet = &NON_ALPHANUMERIC
    .remove(b'-')
    .remove(b'.')
    .remove(b'_')
    .remove(b'~');

/// Returns an access token that is valid now, with the permission `Files.ReadWrite`. It is called
/// before every request, so it should keep the token and only get a new one shortly before the old
/// one expires. It fails with [`StorageError::SignInRequired`] when the user has to sign in again.
pub type TokenProvider = Box<dyn Fn() -> Result<String, StorageError> + Send + Sync>;

/// One folder in the user's own OneDrive, with its subfolders.
pub struct OneDrive {
    http: Http,
    /// Where Graph is; a local server in tests.
    graph: String,
    folder: ItemId,
}

impl OneDrive {
    /// `folder` is the folder's real id, not an alias such as `root`, because files name their
    /// folder by it. [`OneDriveFolders`] finds it.
    pub fn new(folder: ItemId, token: TokenProvider) -> Self {
        Self {
            http: Http::new(token),
            graph: GRAPH.to_owned(),
            folder,
        }
    }

    fn item_url(&self, id: &ItemId) -> String {
        format!("{}/me/drive/items/{}", self.graph, id.0)
    }

    /// The URL of the file at `path` in the folder, whether or not it exists. What follows, such
    /// as `/content`, goes after the closing colon.
    fn url_by_path(&self, path: &str) -> String {
        let path: Vec<_> = (path.split('/'))
            .map(|name| utf8_percent_encode(name, ESCAPED).to_string())
            .collect();
        format!("{}:/{}:", self.item_url(&self.folder), path.join("/"))
    }

    fn get(&self, url: &str) -> Result<Reply, StorageError> {
        self.http.send(&Call::new(Method::GET, url))
    }

    /// The error for a new file whose path exists.
    fn name_taken(&self, path: &str) -> StorageError {
        let existing = (self.get(&self.url_by_path(path))).and_then(Reply::json::<DriveItem>);
        match existing {
            Ok(item) => StorageError::NameTaken { id: item.id },
            // Deleted again, or another device is still uploading it.
            Err(StorageError::NotFound) => {
                StorageError::Unavailable(format!("{path} is being changed by another device"))
            }
            Err(error) => error,
        }
    }
}

impl CloudStorage for OneDrive {
    fn changes(&self, cursor: Option<&Cursor>) -> Result<ChangeList, StorageError> {
        let mut url = match cursor {
            Some(cursor) => cursor.0.clone(),
            None => format!("{}/delta", self.item_url(&self.folder)),
        };
        let mut changes = Vec::new();
        loop {
            let reply = self.get(&url)?;
            if reply.status() == StatusCode::GONE {
                return Err(StorageError::CursorRejected);
            }
            let page: DeltaPage = reply.json()?;
            for item in page.value {
                changes.extend(item.into_change(&self.folder)?);
            }
            match (page.next_link, page.delta_link) {
                (Some(next), _) => url = next,
                (None, Some(delta)) => {
                    return Ok(ChangeList {
                        changes,
                        cursor: Cursor(delta),
                    });
                }
                (None, None) => {
                    let message = "OneDrive sent an incomplete list of changes";
                    return Err(StorageError::Unavailable(message.to_owned()));
                }
            }
        }
    }

    fn read(&self, id: &ItemId) -> Result<RemoteFile, StorageError> {
        // The version first: if the file changes in between, it is older than the contents.
        let item: DriveItem = self.get(&self.item_url(id))?.json()?;
        let version = item.version()?;
        let parent = item.parent_in(&self.folder)?;
        let mut reply = self.get(&format!("{}/content", self.item_url(id)))?;
        // Usually a redirect to a URL that needs no token and must not get it.
        if let Some(download) = reply.redirect() {
            reply = (self.http).send(&Call::new(Method::GET, &download).without_token())?;
        }
        Ok(RemoteFile {
            contents: reply.contents()?,
            version,
            parent,
        })
    }

    /// OneDrive creates the folders that are missing on the way to `path`.
    fn create(&self, path: &str, contents: &[u8]) -> Result<RemoteItem, StorageError> {
        let reply = self.upload_new(path, contents)?;
        if reply.status() == StatusCode::CONFLICT {
            return Err(self.name_taken(path));
        }
        reply.json::<DriveItem>()?.into_remote_item(&self.folder)
    }

    fn replace(
        &self,
        id: &ItemId,
        expected: &VersionTag,
        contents: &[u8],
    ) -> Result<VersionTag, StorageError> {
        let reply = self.upload_over(id, expected, contents)?;
        reply.json::<DriveItem>()?.version()
    }

    /// The file goes to OneDrive's recycle bin.
    fn delete(&self, id: &ItemId, expected: &VersionTag) -> Result<(), StorageError> {
        let url = self.item_url(id);
        let call = Call::new(Method::DELETE, &url).if_match(expected);
        self.http.send(&call)?.success().map(drop)
    }
}
