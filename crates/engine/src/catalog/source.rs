//! What the library shows: a folder, an album, a search, or a smart collection.

use std::path::PathBuf;

use rohditor_catalog::index::IndexQuery;
use rohditor_sidecar::PhotoId;

#[derive(Debug, Clone, PartialEq)]
pub enum CatalogSource {
    /// The photos directly in a folder.
    Folder(PathBuf),
    /// Photos (and virtual copies) from any folder.
    Album { name: String, photos: Vec<PhotoId> },
    /// Photos matching an active catalog index search.
    Search {
        query: Box<IndexQuery>,
        photos: Vec<PhotoId>,
    },
    /// Photos matching a saved smart collection.
    SmartCollection { name: String, photos: Vec<PhotoId> },
}

impl CatalogSource {
    /// The folder's, album's, search's, or smart collection's title.
    #[must_use]
    pub fn title(&self) -> String {
        match self {
            Self::Folder(folder) => folder.file_name().map_or_else(
                || folder.display().to_string(),
                |name| name.to_string_lossy().into_owned(),
            ),
            Self::Album { name, .. } | Self::SmartCollection { name, .. } => name.clone(),
            Self::Search { query, .. } => {
                if query.is_empty() {
                    "Search".to_owned()
                } else {
                    format!("Search: {}", query.summary())
                }
            }
        }
    }

    /// Whether both are the same folder, album, search, or smart collection,
    /// whose matching photos may have changed since the last scan.
    #[must_use]
    pub fn is_same_place(&self, other: &Self) -> bool {
        match (self, other) {
            (Self::Folder(one), Self::Folder(other)) => one == other,
            (Self::Album { name: one, .. }, Self::Album { name: other, .. }) => one == other,
            (Self::Search { .. }, Self::Search { .. }) => true,
            (
                Self::SmartCollection { name: one, .. },
                Self::SmartCollection { name: other, .. },
            ) => one == other,
            _ => false,
        }
    }

    /// Whether showing this source shows `photo`.
    #[must_use]
    pub fn contains(&self, photo: &PhotoId) -> bool {
        match self {
            Self::Folder(folder) => photo.path().parent() == Some(folder),
            Self::Album { photos, .. }
            | Self::Search { photos, .. }
            | Self::SmartCollection { photos, .. } => photos.iter().any(|id| id == photo),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn album(name: &str, photos: &[&str]) -> CatalogSource {
        CatalogSource::Album {
            name: name.to_owned(),
            photos: photos.iter().map(|p| PhotoId::original(*p)).collect(),
        }
    }

    #[test]
    fn a_folder_contains_only_its_direct_photos() {
        let folder = CatalogSource::Folder("/photos".into());
        assert!(folder.contains(&PhotoId::original("/photos/a.arw")));
        assert!(folder.contains(&PhotoId::virtual_copy("/photos/a.arw", 2)));
        assert!(!folder.contains(&PhotoId::original("/photos/day/a.arw")));
        assert!(!folder.contains(&PhotoId::original("/a.arw")));
        assert_eq!(folder.title(), "photos");
        assert_eq!(CatalogSource::Folder("/".into()).title(), "/");
    }

    #[test]
    fn an_album_contains_its_photos_and_stays_the_same_when_they_change() {
        let before = album("Best", &["/x/a.arw"]);
        let after = album("Best", &["/x/a.arw", "/y/b.arw"]);
        assert!(after.contains(&PhotoId::original("/y/b.arw")));
        assert!(!before.contains(&PhotoId::original("/y/b.arw")));
        assert!(before.is_same_place(&after));
        assert!(!before.is_same_place(&album("Other", &["/x/a.arw"])));
        assert!(!before.is_same_place(&CatalogSource::Folder("Best".into())));
    }
}
