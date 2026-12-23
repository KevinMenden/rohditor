//! A cloud folder in memory, for tests.

use std::collections::BTreeMap;
use std::sync::{Mutex, MutexGuard, PoisonError};

use crate::storage::{
    Change, ChangeList, CloudStorage, Cursor, ItemId, RemoteFile, RemoteItem, StorageError,
    VersionTag,
};

/// A [`CloudStorage`] in memory. Its own methods play the other device, which writes without
/// asking for a version.
#[derive(Default)]
pub struct MemoryStorage {
    inner: Mutex<Inner>,
}

type Interruption = Box<dyn FnOnce(&MemoryStorage) + Send>;

#[derive(Default)]
struct Inner {
    files: BTreeMap<ItemId, StoredFile>,
    /// Every change since the start; a cursor is a position in it.
    log: Vec<Change>,
    /// Cursors before this position are rejected.
    oldest_cursor: usize,
    /// Numbers the ids and versions.
    counter: u64,
    offline: bool,
    before_next_write: Option<Interruption>,
    reads: usize,
}

struct StoredFile {
    name: String,
    version: VersionTag,
    contents: Vec<u8>,
}

impl MemoryStorage {
    /// Write a file as another device, whatever its version. Returns its id.
    pub fn put(&self, name: &str, contents: &[u8]) -> ItemId {
        let mut inner = self.lock();
        let id = match inner.id_of(name) {
            Some(id) => id,
            None => ItemId(format!("item-{}", inner.count())),
        };
        inner.store(&id, name, contents);
        id
    }

    /// Rename a file as another device, which keeps its id and version. Does nothing if the file
    /// does not exist.
    pub fn rename(&self, id: &ItemId, name: &str) {
        let mut inner = self.lock();
        if let Some(file) = inner.files.get_mut(id) {
            name.clone_into(&mut file.name);
            inner.log_present(id);
        }
    }

    /// Delete a file as another device.
    pub fn remove(&self, id: &ItemId) {
        let mut inner = self.lock();
        if inner.files.remove(id).is_some() {
            inner.log.push(Change::Deleted(id.clone()));
        }
    }

    /// The contents of the file called `name`.
    pub fn contents(&self, name: &str) -> Option<Vec<u8>> {
        let inner = self.lock();
        let id = inner.id_of(name)?;
        Some(inner.files.get(&id)?.contents.clone())
    }

    /// The names of all files, sorted.
    pub fn names(&self) -> Vec<String> {
        let inner = self.lock();
        let mut names: Vec<_> = inner.files.values().map(|file| file.name.clone()).collect();
        names.sort();
        names
    }

    /// How often a file was read.
    pub fn reads(&self) -> usize {
        self.lock().reads
    }

    /// Make every call fail, or work again.
    pub fn set_offline(&self, offline: bool) {
        self.lock().offline = offline;
    }

    /// Reject all cursors handed out so far.
    pub fn reject_cursors(&self) {
        let mut inner = self.lock();
        // One further, so that a cursor to the end of the log is rejected too.
        inner.oldest_cursor += inner.log.len() + 1;
        inner.log.clear();
    }

    /// Run `action` once, just before the next write or delete is checked: another device that
    /// wins the race.
    pub fn before_next_write(&self, action: impl FnOnce(&Self) + Send + 'static) {
        self.lock().before_next_write = Some(Box::new(action));
    }

    fn lock(&self) -> MutexGuard<'_, Inner> {
        self.inner.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn online(&self) -> Result<MutexGuard<'_, Inner>, StorageError> {
        let inner = self.lock();
        if inner.offline {
            return Err(StorageError::Unavailable("offline".to_owned()));
        }
        Ok(inner)
    }

    /// Like [`Self::online`], after the interruption has run.
    fn writing(&self) -> Result<MutexGuard<'_, Inner>, StorageError> {
        // Taken out first, so that the lock is free while it runs.
        let interruption = self.online()?.before_next_write.take();
        if let Some(interruption) = interruption {
            interruption(self);
        }
        self.online()
    }
}

impl Inner {
    fn count(&mut self) -> u64 {
        self.counter += 1;
        self.counter
    }

    fn id_of(&self, name: &str) -> Option<ItemId> {
        let mut files = self.files.iter();
        files
            .find(|(_, file)| file.name == name)
            .map(|(id, _)| id.clone())
    }

    fn item(&self, id: &ItemId) -> Option<RemoteItem> {
        self.files.get(id).map(|file| RemoteItem {
            id: id.clone(),
            name: file.name.clone(),
            version: file.version.clone(),
            size: file.contents.len() as u64,
        })
    }

    fn log_present(&mut self, id: &ItemId) {
        self.log.extend(self.item(id).map(Change::Present));
    }

    fn store(&mut self, id: &ItemId, name: &str, contents: &[u8]) -> VersionTag {
        let version = VersionTag(format!("version-{}", self.count()));
        let file = StoredFile {
            name: name.to_owned(),
            version: version.clone(),
            contents: contents.to_vec(),
        };
        self.files.insert(id.clone(), file);
        self.log_present(id);
        version
    }

    /// The file, if its version is `expected`.
    fn checked(&self, id: &ItemId, expected: &VersionTag) -> Result<&StoredFile, StorageError> {
        let file = self.files.get(id).ok_or(StorageError::NotFound)?;
        if file.version != *expected {
            return Err(StorageError::PreconditionFailed);
        }
        Ok(file)
    }
}

impl CloudStorage for MemoryStorage {
    fn changes(&self, cursor: Option<&Cursor>) -> Result<ChangeList, StorageError> {
        let inner = self.online()?;
        let changes = match cursor {
            None => {
                let ids = inner.files.keys();
                ids.filter_map(|id| inner.item(id))
                    .map(Change::Present)
                    .collect()
            }
            Some(cursor) => (cursor.0.parse::<usize>().ok())
                .and_then(|position| position.checked_sub(inner.oldest_cursor))
                .and_then(|start| inner.log.get(start..))
                .ok_or(StorageError::CursorRejected)?
                .to_vec(),
        };
        let end = inner.oldest_cursor + inner.log.len();
        Ok(ChangeList {
            changes,
            cursor: Cursor(end.to_string()),
        })
    }

    fn read(&self, id: &ItemId) -> Result<RemoteFile, StorageError> {
        let mut inner = self.online()?;
        inner.reads += 1;
        let file = inner.files.get(id).ok_or(StorageError::NotFound)?;
        Ok(RemoteFile {
            contents: file.contents.clone(),
            version: file.version.clone(),
        })
    }

    fn create(&self, name: &str, contents: &[u8]) -> Result<RemoteItem, StorageError> {
        let mut inner = self.writing()?;
        if let Some(id) = inner.id_of(name) {
            return Err(StorageError::NameTaken { id });
        }
        let id = ItemId(format!("item-{}", inner.count()));
        inner.store(&id, name, contents);
        inner.item(&id).ok_or(StorageError::NotFound)
    }

    fn replace(
        &self,
        id: &ItemId,
        expected: &VersionTag,
        contents: &[u8],
    ) -> Result<VersionTag, StorageError> {
        let mut inner = self.writing()?;
        let name = inner.checked(id, expected)?.name.clone();
        Ok(inner.store(id, &name, contents))
    }

    fn delete(&self, id: &ItemId, expected: &VersionTag) -> Result<(), StorageError> {
        let mut inner = self.writing()?;
        inner.checked(id, expected)?;
        inner.files.remove(id);
        inner.log.push(Change::Deleted(id.clone()));
        Ok(())
    }
}
