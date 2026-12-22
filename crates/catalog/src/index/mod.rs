//! Rebuildable SQLite **Index** of RAW capture metadata, marks, and keywords.
//!
//! Sidecars remain the source of truth; deleting the database or changing its
//! schema simply rebuilds the index from the library folders and sidecars.

mod db;
mod query;
mod scan;
mod schema;
mod sidecar;

#[cfg(test)]
mod tests;

pub use db::{
    CatalogIndex, IndexError, IndexFacets, IndexStats, IndexedPhoto, PhotoRecord, ScanProgress,
    ScanReport,
};
pub use query::IndexQuery;
pub use scan::{Walk, walk_supported_files};
pub use schema::INDEX_SCHEMA_VERSION;
pub use sidecar::{
    FileStamp, SidecarIndexData, normalize_keywords, read_sidecar_index_data,
    read_sidecar_index_data_for, sidecar_path_for, stat_sidecar, stat_sidecar_for,
};
