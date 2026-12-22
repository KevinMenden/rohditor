//! Smart collections: saved searches that update themselves as the **Index**
//! changes.
//!
//! Like albums, smart collections live in one JSON file each inside the
//! configuration directory (`smart_collections/`). Deleting or renaming a smart
//! collection never touches any photo or sidecar.

use rohditor_catalog::index::IndexQuery;
use serde::{Deserialize, Serialize};
use thiserror::Error;

use crate::named_files::{NamedFile, NamedFileError, NamedFiles, checked_name};

const SMART_COLLECTION_FORMAT_VERSION: u32 = 1;

/// Why a smart collection could not be created, stored, or found.
#[derive(Debug, Error)]
pub enum SmartCollectionError {
    #[error("a smart collection needs at least one search term or filter")]
    EmptyQuery,

    #[error(transparent)]
    File(#[from] NamedFileError),
}

/// A named [`IndexQuery`] saved by the user.
#[derive(Debug, Clone, PartialEq)]
pub struct SmartCollection {
    name: String,
    query: IndexQuery,
}

impl SmartCollection {
    /// Validate `name` and `query`. Blank search fields are trimmed and
    /// stripped; a completely empty query is rejected.
    pub fn new(name: &str, query: IndexQuery) -> Result<Self, SmartCollectionError> {
        let name = checked_name(name)?;
        let query = query.normalized();
        if query.is_empty() {
            return Err(SmartCollectionError::EmptyQuery);
        }
        Ok(Self { name, query })
    }

    #[must_use]
    pub fn name(&self) -> &str {
        &self.name
    }

    #[must_use]
    pub const fn query(&self) -> &IndexQuery {
        &self.query
    }

    /// Return a copy with an updated query (which must be non-empty).
    pub fn with_query(&self, query: IndexQuery) -> Result<Self, SmartCollectionError> {
        let query = query.normalized();
        if query.is_empty() {
            return Err(SmartCollectionError::EmptyQuery);
        }
        Ok(Self {
            name: self.name.clone(),
            query,
        })
    }
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct SmartCollectionFile {
    format_version: u32,
    name: String,
    query: IndexQuery,
}

impl NamedFile for SmartCollection {
    const DIRECTORY: &'static str = "smart_collections";
    const MAX_FILES: usize = 1024;
    const MAX_FILE_BYTES: u64 = 1024 * 1024;

    fn name(&self) -> &str {
        &self.name
    }

    fn renamed(&self, name: String) -> Self {
        Self {
            name,
            ..self.clone()
        }
    }

    fn to_json(&self) -> serde_json::Result<Vec<u8>> {
        serde_json::to_vec_pretty(&SmartCollectionFile {
            format_version: SMART_COLLECTION_FORMAT_VERSION,
            name: self.name.clone(),
            query: self.query.clone(),
        })
    }

    fn from_json(json: &[u8]) -> Result<Self, String> {
        let file: SmartCollectionFile =
            serde_json::from_slice(json).map_err(|error| error.to_string())?;
        if file.format_version != SMART_COLLECTION_FORMAT_VERSION {
            return Err(format!(
                "unsupported format version {}",
                file.format_version
            ));
        }
        Self::new(&file.name, file.query).map_err(|error| error.to_string())
    }
}

/// The saved smart collections, loaded from `<config directory>/smart_collections`.
pub type SmartCollectionStore = NamedFiles<SmartCollection>;

impl SmartCollectionStore {
    #[must_use]
    pub fn collections(&self) -> &[SmartCollection] {
        self.items()
    }
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::path::PathBuf;
    use std::sync::atomic::{AtomicU64, Ordering};

    use rohditor_sidecar::marks::{ColorLabel, PickFlag};

    use super::*;

    struct TestDir(PathBuf);

    impl TestDir {
        fn new() -> Self {
            static NEXT: AtomicU64 = AtomicU64::new(0);
            let id = NEXT.fetch_add(1, Ordering::Relaxed);
            let path = std::env::temp_dir().join(format!(
                "rohditor-smart-collections-{}-{id}",
                std::process::id()
            ));
            fs::create_dir_all(&path).expect("create test directory");
            Self(path)
        }
    }

    impl Drop for TestDir {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn empty_queries_are_rejected() {
        let err = SmartCollection::new("Empty", IndexQuery::default())
            .expect_err("empty query should be rejected");
        assert!(matches!(err, SmartCollectionError::EmptyQuery));
    }

    #[test]
    fn smart_collections_save_rename_delete_and_reload() {
        let dir = TestDir::new();
        let mut store = SmartCollectionStore::load(Some(&dir.0));
        assert!(store.collections().is_empty());

        let query = IndexQuery {
            camera: Some("Sony ILCE-7M4".to_owned()),
            min_rating: 4,
            label: Some(ColorLabel::Blue),
            flag: Some(PickFlag::Picked),
            ..IndexQuery::default()
        };
        let collection = SmartCollection::new("Top Sony Picks", query.clone()).expect("valid");
        store.save(collection).expect("save");
        assert_eq!(store.collections().len(), 1);

        store.rename("Top Sony Picks", "Best Sony").expect("rename");

        let mut reloaded = SmartCollectionStore::load(Some(&dir.0));
        assert!(reloaded.warnings().is_empty());
        assert_eq!(reloaded.collections().len(), 1);
        let loaded = reloaded.get("Best Sony").expect("found");
        assert_eq!(loaded.query(), &query);

        reloaded.delete("Best Sony").expect("delete");
        assert!(reloaded.collections().is_empty());
    }
}
