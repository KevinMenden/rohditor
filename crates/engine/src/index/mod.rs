//! Background worker and UI-thread state for the SQLite catalog **Index**.
//!
//! Mirrors [`crate::catalog`]: the UI thread sends scan, sidecar-update, and
//! query requests and drains [`IndexEvent`]s when woken via [`crate::WakeFn`].

mod coordinator;

use std::path::PathBuf;

use rohditor_catalog::index::{
    IndexFacets, IndexQuery, IndexStats, IndexedPhoto, ScanProgress, ScanReport,
};

pub use coordinator::IndexCoordinator;

/// Events emitted by the background index worker.
#[derive(Debug)]
pub enum IndexEvent {
    /// Initial database open completed; `needs_rebuild` is true if the DB was
    /// freshly created or reset after a schema change or corruption.
    Ready {
        needs_rebuild: bool,
        stats: IndexStats,
        facets: IndexFacets,
    },
    /// A root or rebuild scan started.
    ScanStarted { rebuild: bool },
    /// Progress reported during an active scan.
    ScanProgress(ScanProgress),
    /// A root, rebuild, or folder scan finished.
    ScanFinished {
        report: ScanReport,
        stats: IndexStats,
        facets: IndexFacets,
    },
    /// The index contents changed (from a scan or a sidecar update); active
    /// searches and smart collections should refresh.
    IndexChanged {
        stats: IndexStats,
        facets: IndexFacets,
    },
    /// Results for an asynchronous [`IndexCoordinator::query`] request.
    QueryResult {
        request_id: u64,
        query: IndexQuery,
        photos: Vec<IndexedPhoto>,
    },
    /// Distinct camera, lens, and keyword facets refreshed.
    FacetsLoaded {
        stats: IndexStats,
        facets: IndexFacets,
    },
    /// An index operation failed.
    Failed {
        operation: &'static str,
        reason: String,
    },
    /// The worker thread panicked unexpectedly.
    WorkerStopped { message: String },
}

/// UI-thread state mirroring the catalog index worker.
#[derive(Debug, Default)]
pub struct IndexState {
    pub scanning: bool,
    pub rebuilding: bool,
    pub progress: Option<ScanProgress>,
    pub last_report: Option<ScanReport>,
    pub stats: IndexStats,
    pub facets: IndexFacets,
    pub error: Option<String>,
    /// Increments whenever the index contents change.
    pub revision: u64,
    /// `true` once the worker reported [`IndexEvent::Ready`] with
    /// `needs_rebuild = true` until a scan completes.
    pub needs_rebuild: bool,
}

impl IndexState {
    /// Apply an event from [`IndexCoordinator`]. Returns `true` if the index
    /// contents changed and live searches or smart collections should re-query.
    pub fn apply_event(&mut self, event: &IndexEvent) -> bool {
        match event {
            IndexEvent::Ready {
                needs_rebuild,
                stats,
                facets,
            } => {
                self.needs_rebuild = *needs_rebuild;
                self.stats = stats.clone();
                self.facets = facets.clone();
                self.error = None;
                false
            }
            IndexEvent::ScanStarted { rebuild } => {
                self.scanning = true;
                self.rebuilding = *rebuild;
                self.progress = None;
                self.error = None;
                false
            }
            IndexEvent::ScanProgress(progress) => {
                self.progress = Some(*progress);
                false
            }
            IndexEvent::ScanFinished {
                report,
                stats,
                facets,
            } => {
                self.scanning = false;
                self.rebuilding = false;
                self.progress = None;
                self.last_report = Some(*report);
                self.stats = stats.clone();
                self.facets = facets.clone();
                self.needs_rebuild = false;
                if report.changed() {
                    self.revision = self.revision.wrapping_add(1);
                    true
                } else {
                    false
                }
            }
            IndexEvent::IndexChanged { stats, facets } => {
                self.stats = stats.clone();
                self.facets = facets.clone();
                self.revision = self.revision.wrapping_add(1);
                true
            }
            IndexEvent::FacetsLoaded { stats, facets } => {
                self.stats = stats.clone();
                self.facets = facets.clone();
                false
            }
            IndexEvent::Failed { operation, reason } => {
                self.scanning = false;
                self.rebuilding = false;
                self.progress = None;
                self.error = Some(format!("Index {operation} failed: {reason}"));
                false
            }
            IndexEvent::WorkerStopped { message } => {
                self.scanning = false;
                self.rebuilding = false;
                self.progress = None;
                self.error = Some(message.clone());
                false
            }
            IndexEvent::QueryResult { .. } => false,
        }
    }

    /// Short status line for Settings and toolbars.
    #[must_use]
    pub fn status_summary(&self) -> String {
        if self.scanning {
            let verb = if self.rebuilding {
                "Rebuilding index"
            } else {
                "Indexing"
            };
            match self.progress {
                Some(progress) if progress.total > 0 => {
                    format!("{verb}… {} / {}", progress.scanned, progress.total)
                }
                _ => format!("{verb}…"),
            }
        } else {
            let count = self.stats.photo_count;
            let noun = if count == 1 { "photo" } else { "photos" };
            format!("{count} {noun} indexed")
        }
    }
}

/// Extract photo paths from query results in order.
#[must_use]
pub fn result_paths(photos: &[IndexedPhoto]) -> Vec<PathBuf> {
    photos.iter().map(|photo| photo.path.clone()).collect()
}

/// Extract photo identities (including **Virtual copies**) from query results in order.
#[must_use]
pub fn result_photo_ids(photos: &[IndexedPhoto]) -> Vec<rohditor_catalog::PhotoId> {
    photos
        .iter()
        .map(|photo| match photo.copy {
            Some(copy) => rohditor_catalog::PhotoId::virtual_copy(photo.path.clone(), copy),
            None => rohditor_catalog::PhotoId::original(photo.path.clone()),
        })
        .collect()
}
