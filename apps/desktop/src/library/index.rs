//! Catalog search index, live search queries, and smart collections on [`Library`].

use std::path::{Path, PathBuf};

use gpui::Context;
use rohditor_catalog::PhotoId;
use rohditor_catalog::index::IndexQuery;
use rohditor_engine::catalog::CatalogSource;
use rohditor_engine::index::{IndexEvent, IndexState, result_photo_ids};
use rohditor_engine::library_file::Shown;
use rohditor_engine::smart_collections::{SmartCollection, SmartCollectionError};

use super::Library;

/// What an in-flight index query is populating.
#[derive(Debug, Clone)]
pub(super) enum PendingSearchTarget {
    Search,
    SmartCollection(String),
}

impl Library {
    /// Current state of the background SQLite catalog index.
    pub const fn index_state(&self) -> &IndexState {
        &self.index_state
    }

    /// Configured library root folders (shared with the file tree).
    pub fn library_roots(&self) -> &[PathBuf] {
        self.tree.roots()
    }

    /// Add a library root folder, save it, and index it in the background.
    pub fn add_library_root(&mut self, folder: PathBuf, cx: &mut Context<Self>) {
        self.change_tree(|tree| tree.add_root(folder), cx);
        self.save();
        self.rescan_index(cx);
    }

    /// Trigger an incremental scan of all configured library root folders.
    pub fn rescan_index(&mut self, cx: &mut Context<Self>) {
        let roots = self.tree.roots().to_vec();
        if let Err(error) = self.index.scan_roots(roots) {
            self.index_state.error = Some(error);
        }
        cx.notify();
    }

    /// Re-probe every file in all library root folders and re-read their sidecars,
    /// ignoring stored file stamps.
    pub fn rebuild_index(&mut self, cx: &mut Context<Self>) {
        let roots = self.tree.roots().to_vec();
        if let Err(error) = self.index.rebuild(roots) {
            self.index_state.error = Some(error);
        }
        cx.notify();
    }

    /// `id`'s sidecar was written on disk: its row in the index and its
    /// thumbnail follow.
    pub fn notify_sidecar_saved(&mut self, id: PhotoId) {
        let _ = self.coordinator.sidecar_saved(id.clone());
        let _ = self.index.refresh_photo_sidecar(id);
    }

    /// Saved smart collections, sorted by name.
    pub fn smart_collections(&self) -> &[SmartCollection] {
        self.smart_collections.collections()
    }

    /// Warnings from skipped smart collection files on load.
    pub fn smart_collection_warnings(&self) -> &[String] {
        self.smart_collections.warnings()
    }

    /// The active smart collection name, if one is currently shown.
    pub fn shown_smart_collection(&self) -> Option<&str> {
        self.active_smart_collection.as_deref()
    }

    /// The active search or smart collection query.
    pub const fn active_query(&self) -> &IndexQuery {
        &self.active_query
    }

    /// Whether the library is currently showing a search or smart collection.
    pub fn is_searching(&self) -> bool {
        self.active_smart_collection.is_some()
            || !self.active_query.is_empty()
            || matches!(
                self.catalog.source(),
                Some(CatalogSource::Search { .. } | CatalogSource::SmartCollection { .. })
            )
    }

    /// Run a search query across the catalog index and show matching photos in
    /// the gallery/filmstrip. Clearing every criterion returns to the previous
    /// folder or album.
    pub fn run_search(&mut self, query: IndexQuery, cx: &mut Context<Self>) {
        let query = query.normalized();
        if query.is_empty() {
            self.clear_search(cx);
            return;
        }
        self.remember_non_search_source();
        self.active_smart_collection = None;
        self.active_query = query.clone();
        self.dispatch_query(query, PendingSearchTarget::Search);
        cx.notify();
    }

    /// Clear the active search or smart collection and return to the previous
    /// folder or album if one was open.
    pub fn clear_search(&mut self, cx: &mut Context<Self>) {
        let was_active = self.is_searching();
        self.active_query = IndexQuery::default();
        self.active_smart_collection = None;
        self.pending_query = None;
        if !was_active {
            return;
        }
        if let Some(previous) = self.previous_source.take() {
            match previous {
                Shown::Folder(folder) => self.show_folder(folder, cx),
                Shown::Album(name) => self.show_album(&name, cx),
                Shown::SmartCollection(_) => {}
            }
        } else {
            self.catalog.clear();
            self.file.shown = None;
            self.save();
            self.tick(cx);
        }
    }

    /// Show a saved smart collection by name; does nothing if not found.
    pub fn show_smart_collection(&mut self, name: &str, cx: &mut Context<Self>) {
        let Some(collection) = self.smart_collections.get(name).cloned() else {
            return;
        };
        self.remember_non_search_source();
        self.active_smart_collection = Some(collection.name().to_owned());
        self.active_query = collection.query().clone();
        self.file.shown = Some(Shown::SmartCollection(collection.name().to_owned()));
        self.save();
        self.dispatch_query(
            collection.query().clone(),
            PendingSearchTarget::SmartCollection(collection.name().to_owned()),
        );
        cx.notify();
    }

    /// Save `query` as a new named smart collection and show it.
    pub fn create_smart_collection(
        &mut self,
        name: &str,
        query: IndexQuery,
        cx: &mut Context<Self>,
    ) -> Result<(), SmartCollectionError> {
        let collection = SmartCollection::new(name, query)?;
        let saved_name = collection.name().to_owned();
        self.smart_collections.save(collection)?;
        self.show_smart_collection(&saved_name, cx);
        Ok(())
    }

    /// Rename an existing smart collection.
    pub fn rename_smart_collection(
        &mut self,
        name: &str,
        new_name: &str,
        cx: &mut Context<Self>,
    ) -> Result<(), SmartCollectionError> {
        self.smart_collections.rename(name, new_name)?;
        if self.active_smart_collection.as_deref() == Some(name) {
            self.show_smart_collection(new_name, cx);
        }
        cx.notify();
        Ok(())
    }

    /// Delete a smart collection. If it was shown, clear back to the previous
    /// folder/album or the open photo's folder.
    pub fn delete_smart_collection(
        &mut self,
        name: &str,
        cx: &mut Context<Self>,
    ) -> Result<(), SmartCollectionError> {
        self.smart_collections.delete(name)?;
        if self.active_smart_collection.as_deref() == Some(name) {
            self.active_smart_collection = None;
            self.active_query = IndexQuery::default();
            self.pending_query = None;
            if let Some(previous) = self.previous_source.take() {
                match previous {
                    Shown::Folder(folder) => self.show_folder(folder, cx),
                    Shown::Album(album) => self.show_album(&album, cx),
                    Shown::SmartCollection(_) => {}
                }
            } else {
                let open = self.state.selection.open();
                match open
                    .and_then(|id| id.path().parent())
                    .map(Path::to_path_buf)
                {
                    Some(folder) => self.show_folder(folder, cx),
                    None => {
                        self.catalog.clear();
                        self.file.shown = None;
                        self.save();
                        self.tick(cx);
                    }
                }
            }
        }
        cx.notify();
        Ok(())
    }

    /// Process events arriving from the background index worker.
    pub(super) fn tick_index(&mut self, cx: &mut Context<Self>) {
        let events: Vec<IndexEvent> = self.index.try_events().collect();
        if events.is_empty() {
            return;
        }
        let mut index_changed = false;
        let mut initial_scan_needed = false;
        for event in events {
            if let IndexEvent::Ready { needs_rebuild, .. } = &event
                && (*needs_rebuild || !self.tree.roots().is_empty())
            {
                initial_scan_needed = true;
            }
            if self.index_state.apply_event(&event) {
                index_changed = true;
            }
            if let IndexEvent::QueryResult {
                request_id,
                query,
                photos,
            } = event
            {
                let matches_pending = self
                    .pending_query
                    .as_ref()
                    .is_some_and(|(id, _)| *id == request_id);
                if matches_pending {
                    let Some((_, target)) = self.pending_query.take() else {
                        continue;
                    };
                    let ids = result_photo_ids(&photos);
                    let source = match target {
                        PendingSearchTarget::Search => CatalogSource::Search {
                            query: Box::new(query),
                            photos: ids,
                        },
                        PendingSearchTarget::SmartCollection(name) => {
                            CatalogSource::SmartCollection { name, photos: ids }
                        }
                    };
                    self.error = self.coordinator.show(source).err();
                }
            }
        }
        if initial_scan_needed && !self.tree.roots().is_empty() && !self.index_state.scanning {
            let roots = self.tree.roots().to_vec();
            let _ = self.index.scan_roots(roots);
        }
        if index_changed {
            self.refresh_active_search();
        }
        cx.notify();
    }

    /// Re-run the active search or smart collection whenever the index changes.
    fn refresh_active_search(&mut self) {
        if let Some(name) = self.active_smart_collection.clone() {
            if let Some(collection) = self.smart_collections.get(&name).cloned() {
                self.dispatch_query(
                    collection.query().clone(),
                    PendingSearchTarget::SmartCollection(name),
                );
            }
        } else if !self.active_query.is_empty() {
            let query = self.active_query.clone();
            self.dispatch_query(query, PendingSearchTarget::Search);
        }
    }

    fn dispatch_query(&mut self, query: IndexQuery, target: PendingSearchTarget) {
        self.query_seq = self.query_seq.wrapping_add(1);
        let request_id = self.query_seq;
        self.pending_query = Some((request_id, target));
        if let Err(error) = self.index.query(request_id, query) {
            self.index_state.error = Some(error);
        }
    }

    fn remember_non_search_source(&mut self) {
        if self.previous_source.is_none()
            && let Some(shown @ (Shown::Folder(_) | Shown::Album(_))) = &self.file.shown
        {
            self.previous_source = Some(shown.clone());
        }
    }
}
