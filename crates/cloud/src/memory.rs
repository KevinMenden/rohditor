//! A cloud folder in memory, for tests.

use std::collections::BTreeMap;
use std::sync::{Mutex, MutexGuard, PoisonError};

use crate::storage::{
    Change, ChangeList, CloudStorage, Cursor, FolderItem, ItemId, RemoteFile, RemoteItem,
    StorageError, VersionTag,
};

/// A [`CloudStorage`] in memory. Its own methods play the other device, which writes without
/// asking for a version. Files and folders are named by their paths, with `/` between the names.
///
/// Its list of changes is as short as [`CloudStorage::changes`] allows: what happens to a folder
/// names only the folder, not what is in it.
#[derive(Default)]
pub struct MemoryStorage {
    inner: Mutex<Inner>,
}

type Interruption = Box<dyn FnOnce(&MemoryStorage) + Send>;

#[derive(Default)]
struct Inner {
    files: BTreeMap<ItemId, StoredFile>,
    folders: BTreeMap<ItemId, FolderItem>,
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
    parent: Option<ItemId>,
    name: String,
    version: VersionTag,
    contents: Vec<u8>,
}

impl MemoryStorage {
    /// Write a file as another device, whatever its version. Returns its id.
    pub fn put(&self, path: &str, contents: &[u8]) -> ItemId {
        let mut inner = self.lock();
        let id = match inner.id_of(path) {
            Some(id) => id,
            None => inner.new_id("item"),
        };
        inner.store(&id, path, contents);
        id
    }

    /// Rename or move a file as another device, which keeps its id and version. Does nothing if the
    /// file does not exist.
    pub fn rename(&self, id: &ItemId, path: &str) {
        let mut inner = self.lock();
        if !inner.files.contains_key(id) {
            return;
        }
        let (parent, name) = inner.place(path);
        if let Some(file) = inner.files.get_mut(id) {
            (file.parent, file.name) = (parent, name);
            inner.log_file(id);
        }
    }

    /// Delete a file, or a folder with all that is in it, as another device.
    pub fn remove(&self, id: &ItemId) {
        let mut inner = self.lock();
        let was_file = inner.files.remove(id).is_some();
        if was_file || inner.folders.contains_key(id) {
            inner.remove_contents(id);
            inner.folders.remove(id);
            inner.log.push(Change::Deleted(id.clone()));
        }
    }

    /// The id of the folder at `path`.
    pub fn folder(&self, path: &str) -> Option<ItemId> {
        self.lock().folder_at(path)
    }

    /// Rename or move a folder with all that is in it, as another device. Only the folder is named
    /// in the list of changes.
    pub fn move_folder(&self, id: &ItemId, path: &str) {
        let mut inner = self.lock();
        let (parent, name) = inner.place(path);
        if let Some(folder) = inner.folders.get_mut(id) {
            (folder.parent, folder.name) = (parent, name);
            let folder = folder.clone();
            inner.log.push(Change::Folder(folder));
        }
    }

    /// Move a folder with all that is in it out of the main folder, as another device.
    pub fn move_folder_out(&self, id: &ItemId) {
        let mut inner = self.lock();
        inner.remove_contents(id);
        if let Some(mut folder) = inner.folders.remove(id) {
            folder.parent = Some(ItemId("elsewhere".to_owned()));
            inner.log.push(Change::Folder(folder));
        }
    }

    /// Move a folder into the main folder, as another device: `files` are in it already, so only
    /// the folder is named in the list of changes. Returns its id.
    pub fn move_folder_in(&self, path: &str, files: &[(&str, &[u8])]) -> ItemId {
        let mut inner = self.lock();
        let (parent, name) = inner.place(path);
        let id = inner.add_folder(parent, name);
        let listed = inner.log.len();
        for (file, contents) in files {
            let file_id = inner.new_id("item");
            inner.store(&file_id, &format!("{path}/{file}"), contents);
        }
        inner.log.truncate(listed);
        id
    }

    /// The contents of the file at `path`.
    pub fn contents(&self, path: &str) -> Option<Vec<u8>> {
        let inner = self.lock();
        let id = inner.id_of(path)?;
        Some(inner.files.get(&id)?.contents.clone())
    }

    /// The paths of all files, sorted.
    pub fn names(&self) -> Vec<String> {
        let inner = self.lock();
        let mut paths: Vec<_> = (inner.files.values())
            .map(|file| inner.path(file.parent.as_ref(), &file.name))
            .collect();
        paths.sort();
        paths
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

    fn new_id(&mut self, kind: &str) -> ItemId {
        ItemId(format!("{kind}-{}", self.count()))
    }

    fn path(&self, parent: Option<&ItemId>, name: &str) -> String {
        match parent.and_then(|id| self.folders.get(id)) {
            Some(folder) => {
                let parent = self.path(folder.parent.as_ref(), &folder.name);
                format!("{parent}/{name}")
            }
            None => name.to_owned(),
        }
    }

    fn id_of(&self, path: &str) -> Option<ItemId> {
        let mut files = self.files.iter();
        files
            .find(|(_, file)| self.path(file.parent.as_ref(), &file.name) == path)
            .map(|(id, _)| id.clone())
    }

    fn folder_at(&self, path: &str) -> Option<ItemId> {
        let mut folders = self.folders.values();
        folders
            .find(|folder| self.path(folder.parent.as_ref(), &folder.name) == path)
            .map(|folder| folder.id.clone())
    }

    /// The folder and name for a file or folder at `path`, creating the folders that are missing.
    fn place(&mut self, path: &str) -> (Option<ItemId>, String) {
        let Some((folder, name)) = path.rsplit_once('/') else {
            return (None, path.to_owned());
        };
        let id = match self.folder_at(folder) {
            Some(id) => id,
            None => {
                let (parent, name) = self.place(folder);
                self.add_folder(parent, name)
            }
        };
        (Some(id), name.to_owned())
    }

    fn add_folder(&mut self, parent: Option<ItemId>, name: String) -> ItemId {
        let id = self.new_id("folder");
        let folder = FolderItem {
            id: id.clone(),
            parent,
            name,
        };
        self.log.push(Change::Folder(folder.clone()));
        self.folders.insert(id.clone(), folder);
        id
    }

    /// Forget all that is in the folder `id`, without listing it.
    fn remove_contents(&mut self, id: &ItemId) {
        let inside = |parent: &Option<ItemId>| parent.as_ref() == Some(id);
        self.files.retain(|_, file| !inside(&file.parent));
        let subfolders: Vec<_> = (self.folders.values())
            .filter(|folder| inside(&folder.parent))
            .map(|folder| folder.id.clone())
            .collect();
        for subfolder in subfolders {
            self.remove_contents(&subfolder);
            self.folders.remove(&subfolder);
        }
    }

    fn item(&self, id: &ItemId) -> Option<RemoteItem> {
        self.files.get(id).map(|file| RemoteItem {
            id: id.clone(),
            parent: file.parent.clone(),
            name: file.name.clone(),
            version: file.version.clone(),
            size: file.contents.len() as u64,
        })
    }

    fn log_file(&mut self, id: &ItemId) {
        self.log.extend(self.item(id).map(Change::File));
    }

    fn store(&mut self, id: &ItemId, path: &str, contents: &[u8]) -> VersionTag {
        let version = VersionTag(format!("version-{}", self.count()));
        let (parent, name) = self.place(path);
        let file = StoredFile {
            parent,
            name,
            version: version.clone(),
            contents: contents.to_vec(),
        };
        self.files.insert(id.clone(), file);
        self.log_file(id);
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
                let folders = inner.folders.values().cloned().map(Change::Folder);
                let files = inner.files.keys().filter_map(|id| inner.item(id));
                folders.chain(files.map(Change::File)).collect()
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
            parent: file.parent.clone(),
        })
    }

    fn create(&self, path: &str, contents: &[u8]) -> Result<RemoteItem, StorageError> {
        let mut inner = self.writing()?;
        if let Some(id) = inner.id_of(path) {
            return Err(StorageError::NameTaken { id });
        }
        let id = inner.new_id("item");
        inner.store(&id, path, contents);
        inner.item(&id).ok_or(StorageError::NotFound)
    }

    fn replace(
        &self,
        id: &ItemId,
        expected: &VersionTag,
        contents: &[u8],
    ) -> Result<VersionTag, StorageError> {
        let mut inner = self.writing()?;
        let file = inner.checked(id, expected)?;
        let path = inner.path(file.parent.as_ref(), &file.name);
        Ok(inner.store(id, &path, contents))
    }

    fn delete(&self, id: &ItemId, expected: &VersionTag) -> Result<(), StorageError> {
        let mut inner = self.writing()?;
        inner.checked(id, expected)?;
        inner.files.remove(id);
        inner.log.push(Change::Deleted(id.clone()));
        Ok(())
    }
}
