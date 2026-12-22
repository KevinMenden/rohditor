//! The album tree: every album, with its photos listed below it while it is
//! expanded.
//!
//! Pure state over an [`AlbumStore`](super::AlbumStore)'s albums. It keeps no
//! copy of them: every change takes the current albums and rebuilds the rows,
//! so the caller passes them again whenever they changed (see
//! [`AlbumTree::sync`]).

use std::collections::HashSet;
use std::path::Path;

use rohditor_catalog::PhotoId;

use super::Album;
use crate::catalog::folder_tree::TreeNavigation;

/// One visible line of the tree.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AlbumTreeRow {
    Album {
        name: String,
        /// How many photos it holds.
        photos: usize,
        expanded: bool,
    },
    /// A photo (or **Virtual copy**) of the album above it, one level in.
    Photo {
        album: String,
        id: PhotoId,
        /// The display name.
        name: String,
    },
}

impl AlbumTreeRow {
    /// The album, or the album the photo is in.
    pub fn album(&self) -> &str {
        match self {
            Self::Album { name, .. } | Self::Photo { album: name, .. } => name,
        }
    }

    pub fn photo(&self) -> Option<&PhotoId> {
        match self {
            Self::Album { .. } => None,
            Self::Photo { id, .. } => Some(id),
        }
    }

    fn place(&self) -> AlbumTreePlace {
        AlbumTreePlace {
            album: self.album().to_owned(),
            photo: self.photo().cloned(),
        }
    }
}

/// Where a row is. A photo can be in several albums, so its id alone does not say.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AlbumTreePlace {
    pub album: String,
    /// None for the album's own row.
    pub photo: Option<PhotoId>,
}

impl AlbumTreePlace {
    pub fn album(album: &str) -> Self {
        Self {
            album: album.to_owned(),
            photo: None,
        }
    }

    pub fn photo(album: &str, photo: &PhotoId) -> Self {
        Self {
            album: album.to_owned(),
            photo: Some(photo.clone()),
        }
    }

    fn is(&self, row: &AlbumTreeRow) -> bool {
        row.album() == self.album && row.photo() == self.photo.as_ref()
    }
}

#[derive(Debug, Default)]
pub struct AlbumTree {
    /// By album name.
    expanded: HashSet<String>,
    rows: Vec<AlbumTreeRow>,
    /// The row the keyboard is at.
    cursor: Option<AlbumTreePlace>,
}

impl AlbumTree {
    /// Take over changed albums: forget the ones that are gone.
    pub fn sync(&mut self, albums: &[Album]) {
        self.expanded
            .retain(|name| albums.iter().any(|album| album.name() == name));
        self.rebuild(albums);
    }

    /// Keep an album's rows as they were under its new name. The albums are
    /// the renamed ones.
    pub fn rename(&mut self, name: &str, new_name: &str, albums: &[Album]) {
        if self.expanded.remove(name) {
            self.expanded.insert(new_name.to_owned());
        }
        if let Some(cursor) = self.cursor.as_mut().filter(|cursor| cursor.album == name) {
            new_name.clone_into(&mut cursor.album);
        }
        self.sync(albums);
    }

    /// The visible lines, top to bottom.
    pub fn rows(&self) -> &[AlbumTreeRow] {
        &self.rows
    }

    pub fn row_of(&self, place: &AlbumTreePlace) -> Option<usize> {
        self.rows.iter().position(|row| place.is(row))
    }

    pub fn is_expanded(&self, album: &str) -> bool {
        self.expanded.contains(album)
    }

    pub fn expand(&mut self, album: &str, albums: &[Album]) {
        self.expanded.insert(album.to_owned());
        self.rebuild(albums);
    }

    pub fn collapse(&mut self, album: &str, albums: &[Album]) {
        self.expanded.remove(album);
        self.rebuild(albums);
    }

    pub fn toggle(&mut self, album: &str, albums: &[Album]) {
        if self.is_expanded(album) {
            self.collapse(album, albums);
        } else {
            self.expand(album, albums);
        }
    }

    /// A click on an album, which also shows it. One that was not shown yet is
    /// only opened; one that was opens and closes.
    pub fn click_album(&mut self, album: &str, was_shown: bool, albums: &[Album]) {
        if was_shown {
            self.toggle(album, albums);
        } else if !self.is_expanded(album) {
            self.expand(album, albums);
        }
        self.cursor = Some(AlbumTreePlace::album(album));
    }

    pub fn cursor(&self) -> Option<&AlbumTreePlace> {
        self.cursor.as_ref()
    }

    pub fn set_cursor(&mut self, place: AlbumTreePlace) {
        self.cursor = Some(place);
    }

    /// The row the cursor is at, unless it is gone.
    pub fn cursor_row(&self) -> Option<usize> {
        self.row_of(self.cursor.as_ref()?)
    }

    /// Move the cursor and return its row. Without a cursor, every step goes to
    /// the first row.
    pub fn navigate(&mut self, step: TreeNavigation, albums: &[Album]) -> Option<usize> {
        let last = self.rows.len().checked_sub(1)?;
        let Some(at) = self.cursor_row() else {
            self.cursor = Some(self.rows[0].place());
            return Some(0);
        };
        let target = match (&self.rows[at], step) {
            (_, TreeNavigation::Up) => at.saturating_sub(1),
            (_, TreeNavigation::Down) => (at + 1).min(last),
            (_, TreeNavigation::Home) => 0,
            (_, TreeNavigation::End) => last,
            (AlbumTreeRow::Album { name, expanded, .. }, TreeNavigation::Left) => {
                if *expanded {
                    let name = name.clone();
                    self.collapse(&name, albums);
                }
                at
            }
            (AlbumTreeRow::Photo { album, .. }, TreeNavigation::Left) => {
                self.row_of(&AlbumTreePlace::album(album)).unwrap_or(at)
            }
            (AlbumTreeRow::Album { name, expanded, .. }, TreeNavigation::Right) => {
                if *expanded {
                    // Its first photo, if it has one.
                    let first = self.rows.get(at + 1).and_then(AlbumTreeRow::photo);
                    if first.is_some() { at + 1 } else { at }
                } else {
                    let name = name.clone();
                    self.expand(&name, albums);
                    at
                }
            }
            (AlbumTreeRow::Photo { .. }, TreeNavigation::Right) => at,
        };
        self.cursor = Some(self.rows[target].place());
        Some(target)
    }

    fn rebuild(&mut self, albums: &[Album]) {
        let mut rows = Vec::new();
        for album in albums {
            let expanded = self.is_expanded(album.name());
            rows.push(AlbumTreeRow::Album {
                name: album.name().to_owned(),
                photos: album.photos().len(),
                expanded,
            });
            if expanded {
                rows.extend(album.photos().iter().map(|id| {
                    let base = file_name(id.path());
                    let name = match id.copy_label() {
                        Some(label) => format!("{base} ({label})"),
                        None => base,
                    };
                    AlbumTreeRow::Photo {
                        album: album.name().to_owned(),
                        id: id.clone(),
                        name,
                    }
                }));
            }
        }
        self.rows = rows;
        // A photo that is no longer listed leaves the cursor on its album.
        if let Some(cursor) = self.cursor.take() {
            let album = AlbumTreePlace::album(&cursor.album);
            self.cursor = if self.row_of(&cursor).is_some() {
                Some(cursor)
            } else {
                self.row_of(&album).is_some().then_some(album)
            };
        }
    }
}

fn file_name(path: &Path) -> String {
    path.file_name().map_or_else(
        || path.display().to_string(),
        |name| name.to_string_lossy().into_owned(),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::albums::tests::path;

    fn id(name: &str) -> PhotoId {
        PhotoId::original(path(name))
    }

    fn album(name: &str, photos: &[&str]) -> Album {
        let photos: Vec<PhotoId> = photos.iter().copied().map(id).collect();
        Album::new(name, &photos).expect("valid album")
    }

    fn albums() -> Vec<Album> {
        vec![
            album("Best", &["/b/2.arw", "/a/1.arw"]),
            album("Empty", &[]),
            album("Trip", &["/a/1.arw"]),
        ]
    }

    fn lines(tree: &AlbumTree) -> Vec<String> {
        let line = |row: &AlbumTreeRow| match row {
            AlbumTreeRow::Album {
                name,
                photos,
                expanded,
            } => format!("{}{name} ({photos})", if *expanded { "v " } else { "> " }),
            AlbumTreeRow::Photo { name, .. } => format!("  {name}"),
        };
        tree.rows().iter().map(line).collect()
    }

    fn cursor(tree: &AlbumTree) -> Option<String> {
        let row = &tree.rows()[tree.cursor_row()?];
        Some(match row.photo() {
            Some(photo) => format!("{}/{}", row.album(), photo.path().display()),
            None => row.album().to_owned(),
        })
    }

    #[test]
    fn expanded_albums_list_their_photos_in_album_order() {
        let albums = albums();
        let mut tree = AlbumTree::default();
        tree.sync(&albums);
        assert_eq!(lines(&tree), ["> Best (2)", "> Empty (0)", "> Trip (1)"]);

        tree.expand("Best", &albums);
        tree.expand("Trip", &albums);
        assert_eq!(
            lines(&tree),
            [
                "v Best (2)",
                "  2.arw",
                "  1.arw",
                "> Empty (0)",
                "v Trip (1)",
                "  1.arw"
            ]
        );
        // The same photo in two albums is two places.
        let in_best = tree.row_of(&AlbumTreePlace::photo("Best", &id("/a/1.arw")));
        let in_trip = tree.row_of(&AlbumTreePlace::photo("Trip", &id("/a/1.arw")));
        assert_eq!((in_best, in_trip), (Some(2), Some(5)));
    }

    #[test]
    fn a_click_opens_an_album_and_only_closes_it_when_it_was_shown() {
        let albums = albums();
        let mut tree = AlbumTree::default();
        tree.sync(&albums);
        tree.click_album("Best", false, &albums);
        tree.click_album("Best", false, &albums);
        assert!(tree.is_expanded("Best"));
        assert_eq!(cursor(&tree).as_deref(), Some("Best"));
        tree.click_album("Best", true, &albums);
        assert!(!tree.is_expanded("Best"));
    }

    #[test]
    fn the_arrow_keys_walk_into_and_out_of_albums() {
        let albums = albums();
        let mut tree = AlbumTree::default();
        tree.sync(&albums);
        let go = |tree: &mut AlbumTree, step| {
            tree.navigate(step, &albums);
            cursor(tree).expect("a cursor")
        };
        assert_eq!(go(&mut tree, TreeNavigation::Down), "Best");
        assert_eq!(go(&mut tree, TreeNavigation::Right), "Best");
        assert!(tree.is_expanded("Best"));
        // Photo paths are platform-specific (`path()` adds a drive on Windows).
        let in_best = |name: &str| format!("Best/{}", path(name).display());
        assert_eq!(go(&mut tree, TreeNavigation::Right), in_best("/b/2.arw"));
        assert_eq!(go(&mut tree, TreeNavigation::Down), in_best("/a/1.arw"));
        assert_eq!(go(&mut tree, TreeNavigation::Right), in_best("/a/1.arw"));
        assert_eq!(go(&mut tree, TreeNavigation::Left), "Best");
        assert_eq!(go(&mut tree, TreeNavigation::Left), "Best");
        assert!(!tree.is_expanded("Best"));
        // An empty album has no photo to go to.
        assert_eq!(go(&mut tree, TreeNavigation::Down), "Empty");
        assert_eq!(go(&mut tree, TreeNavigation::Right), "Empty");
        assert_eq!(go(&mut tree, TreeNavigation::Right), "Empty");
        assert_eq!(go(&mut tree, TreeNavigation::End), "Trip");
        assert_eq!(go(&mut tree, TreeNavigation::Home), "Best");
    }

    #[test]
    fn changes_to_the_albums_keep_what_still_exists() {
        let mut albums = albums();
        let mut tree = AlbumTree::default();
        tree.sync(&albums);
        tree.expand("Best", &albums);
        tree.set_cursor(AlbumTreePlace::photo("Best", &id("/a/1.arw")));

        // The photo at the cursor leaves the album: the cursor goes to the album.
        albums[0] = album("Best", &["/b/2.arw"]);
        tree.sync(&albums);
        assert_eq!(cursor(&tree).as_deref(), Some("Best"));

        // Renamed, it stays open with the cursor on it.
        albums[0] = album("Better", &["/b/2.arw"]);
        tree.rename("Best", "Better", &albums);
        assert_eq!(lines(&tree)[..2], ["v Better (1)", "  2.arw"]);
        assert_eq!(cursor(&tree).as_deref(), Some("Better"));

        // Deleted, it is forgotten, also if one of the same name comes back.
        albums.remove(0);
        tree.sync(&albums);
        assert_eq!(cursor(&tree), None);
        albums.insert(0, album("Better", &["/b/2.arw"]));
        tree.sync(&albums);
        assert_eq!(lines(&tree)[0], "> Better (1)");
    }
}
