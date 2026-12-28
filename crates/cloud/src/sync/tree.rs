//! The subfolders of the cloud folder, and the paths that follow from them.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

use crate::file_kind::is_safe_name;
use crate::storage::{FolderItem, ItemId};

/// The subfolders of the synced folder, by id. `None` as a folder stands for the synced folder
/// itself.
///
/// A provider may write an id in another case when it names it as a parent, as OneDrive does, so
/// the case of ids does not count.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(transparent)]
pub(crate) struct FolderTree(BTreeMap<String, FolderItem>);

impl FolderTree {
    pub(crate) fn insert(&mut self, folder: FolderItem) {
        self.0.insert(key(&folder.id), folder);
    }

    pub(crate) fn remove(&mut self, id: &ItemId) {
        self.0.remove(&key(id));
    }

    pub(crate) fn knows(&self, folder: Option<&ItemId>) -> bool {
        folder.is_none_or(|id| self.0.contains_key(&key(id)))
    }

    /// The path of a folder, empty for the synced folder. `None` for one that is not in it, and
    /// for one whose files are not synced: a hidden folder, one whose name would lead out of the
    /// folder, or one inside such a folder.
    pub(crate) fn path(&self, folder: Option<&ItemId>) -> Option<String> {
        let mut names = Vec::new();
        let mut next = folder;
        while let Some(id) = next {
            let folder = self.0.get(&key(id))?;
            // More names than folders means that the parents go in a circle.
            if !is_safe_name(&folder.name) || names.len() == self.0.len() {
                return None;
            }
            names.push(folder.name.as_str());
            next = folder.parent.as_ref();
        }
        names.reverse();
        Some(names.join("/"))
    }
}

fn key(id: &ItemId) -> String {
    id.0.to_ascii_lowercase()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn id(id: &str) -> ItemId {
        ItemId(id.to_owned())
    }

    fn tree(folders: &[(&str, Option<&str>, &str)]) -> FolderTree {
        let mut tree = FolderTree::default();
        for (folder, parent, name) in folders {
            tree.insert(FolderItem {
                id: id(folder),
                parent: parent.map(id),
                name: (*name).to_owned(),
            });
        }
        tree
    }

    #[test]
    fn paths_stay_inside_the_folder() {
        let tree = tree(&[
            ("A", None, "2026"),
            ("B", Some("a"), "wedding"),
            ("H", Some("A"), ".thumbnails"),
            ("I", Some("H"), "large"),
            ("U", None, ".."),
            ("S", None, "a/b"),
            ("O", Some("elsewhere"), "moved out"),
            ("C", Some("D"), "c"),
            ("D", Some("C"), "d"),
        ]);
        let path = |folder: &str| tree.path(Some(&id(folder)));
        assert_eq!(tree.path(None).as_deref(), Some(""));
        assert_eq!(path("b").as_deref(), Some("2026/wedding"));
        for unsynced in ["H", "I", "U", "S", "O", "C", "unknown"] {
            assert_eq!(path(unsynced), None, "{unsynced}");
        }
    }
}
