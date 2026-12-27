//! The folder tree, the folder shown, the selection, the thumbnails, the search
//! index, and the smart collections.
//!
//! Follows the [`Session`]: opening a photo shows its folder and reveals it in
//! the tree, saving a sidecar refreshes the photo's row in the search index and
//! its thumbnail, and thumbnails wait while the photo needs the CPU. Showing a folder has the
//! session renew the outdated smart previews in it. The session does not know about the library.

mod albums;
mod index;
mod marks;
mod shown;
mod tree;

use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::time::Duration;

use anyhow::{Result, anyhow};
use gpui::{Context, Entity, Task};
use rohditor_catalog::index::IndexQuery;
use rohditor_engine::albums::{AlbumStore, AlbumTree};
use rohditor_engine::catalog::folder_tree::FolderTree;
use rohditor_engine::catalog::library::LibraryState;
use rohditor_engine::catalog::{CatalogCoordinator, CatalogEvent, CatalogSource, CatalogState};
use rohditor_engine::index::{IndexCoordinator, IndexState};
use rohditor_engine::library_file::{self, LibraryFile, Shown};
use rohditor_engine::luts::LutLibrary;
use rohditor_engine::smart_collections::SmartCollectionStore;

use crate::atlas_image::{AtlasImage, RetiredImages};
use crate::session::{LutsChanged, PhotoOpened, Session, SidecarSaved};
use crate::wake::{self, Woken};

use index::PendingSearchTarget;
pub use shown::ShownPhoto;

/// The catalog's and index's background workers.
pub struct LibraryWorker {
    coordinator: CatalogCoordinator,
    woken: Woken,
    index: IndexCoordinator,
    index_woken: Woken,
}

impl LibraryWorker {
    /// Thumbnails are cached in `thumbnail_cache`, or not at all when it is `None`.
    /// The search index lives at `index_db`, or in memory when it is `None`.
    /// Thumbnails of edited photos apply the LUTs of `luts`.
    pub fn start(
        thumbnail_cache: Option<PathBuf>,
        index_db: Option<PathBuf>,
        luts: LutLibrary,
    ) -> Result<Self> {
        let (wake, woken) = wake::channel();
        let (index_wake, index_woken) = wake::channel();
        Ok(Self {
            coordinator: CatalogCoordinator::new(wake, thumbnail_cache, luts)
                .map_err(|e| anyhow!(e))?,
            woken,
            index: IndexCoordinator::new(index_wake, index_db).map_err(|e| anyhow!(e))?,
            index_woken,
        })
    }
}

pub struct Library {
    session: Entity<Session>,
    /// The setting "Write smart previews", to notice when it is turned on.
    writes_smart_previews: bool,
    coordinator: CatalogCoordinator,
    catalog: CatalogState,
    state: LibraryState<AtlasImage>,
    retired: RetiredImages,
    tree: FolderTree,
    albums: AlbumStore,
    album_tree: AlbumTree,
    index: IndexCoordinator,
    index_state: IndexState,
    smart_collections: SmartCollectionStore,
    active_query: IndexQuery,
    active_smart_collection: Option<String>,
    query_seq: u64,
    pending_query: Option<(u64, PendingSearchTarget)>,
    previous_source: Option<Shown>,
    /// What is remembered, and where.
    file: LibraryFile,
    saved: LibraryFile,
    config: Option<PathBuf>,
    /// The positions whose thumbnails are shown; none while nothing shows them.
    visible: Option<(usize, usize)>,
    error: Option<String>,
    _wake: Task<()>,
    _index_wake: Task<()>,
    timer: Option<Task<()>>,
}

impl Library {
    pub fn new(
        worker: LibraryWorker,
        config: Option<PathBuf>,
        session: &Entity<Session>,
        cx: &mut Context<Self>,
    ) -> Self {
        cx.subscribe(session, |library, _, PhotoOpened(id), cx| {
            library.photo_opened(id, cx);
        })
        .detach();
        cx.subscribe(session, |library, _, SidecarSaved(id), _| {
            library.notify_sidecar_saved(id.clone());
        })
        .detach();
        cx.subscribe(session, |library, _, LutsChanged, _| {
            if let Err(error) = library.coordinator.luts_changed() {
                library.error = Some(error);
            }
        })
        .detach();
        cx.observe(session, |library, session, cx| {
            let session = session.read(cx);
            let editing = session
                .document()
                .is_some_and(|document| document.edits.gesture_active());
            library.coordinator.set_paused(session.busy() || editing);
            let writes = session.settings().write_smart_previews();
            if writes
                && !library.writes_smart_previews
                && let Some(folder) = library.folder()
            {
                session.renew_smart_previews(folder.to_owned());
            }
            library.writes_smart_previews = writes;
            if session.document().is_none() && library.state.selection.open().is_some() {
                library.state.selection.clear_open();
                cx.notify();
            }
        })
        .detach();
        let file = config.as_deref().map(library_file::load);
        let file = file.unwrap_or_default();
        let albums = AlbumStore::load(config.as_deref());
        let mut album_tree = AlbumTree::default();
        album_tree.sync(albums.albums());
        let smart_collections = SmartCollectionStore::load(config.as_deref());
        Self {
            session: session.clone(),
            writes_smart_previews: session.read(cx).settings().write_smart_previews(),
            coordinator: worker.coordinator,
            tree: FolderTree::new(file.roots.iter().cloned()),
            albums,
            album_tree,
            index: worker.index,
            index_state: IndexState::default(),
            smart_collections,
            active_query: IndexQuery::default(),
            active_smart_collection: None,
            query_seq: 0,
            pending_query: None,
            previous_source: None,
            saved: file.clone(),
            file,
            visible: None,
            catalog: CatalogState::default(),
            state: LibraryState::default(),
            retired: RetiredImages::default(),
            config,
            error: None,
            _wake: worker.woken.run(cx, Self::tick),
            _index_wake: worker.index_woken.run(cx, Self::tick_index),
            timer: None,
        }
    }

    /// The folder shown.
    pub fn folder(&self) -> Option<&Path> {
        self.catalog.folder()
    }

    /// The shown folder's photos and thumbnails.
    pub const fn catalog(&self) -> &CatalogState {
        &self.catalog
    }

    /// What went wrong last, for example why the folder shown could not be read.
    pub fn failure(&self) -> Option<&str> {
        self.error.as_deref().or(self.catalog.failure())
    }

    /// That the folder shown has RAW files of formats that are not supported yet.
    pub fn unsupported_raw_note(&self) -> Option<String> {
        self.catalog.unsupported_raw_note()
    }

    /// Add a folder to the tree, index it, and show it.
    pub fn open_folder(&mut self, folder: PathBuf, cx: &mut Context<Self>) {
        self.change_tree(|tree| tree.add_root(folder.clone()), cx);
        self.show_folder(folder, cx);
        self.rescan_index(cx);
    }

    pub fn show_folder(&mut self, folder: PathBuf, cx: &mut Context<Self>) {
        let source = CatalogSource::Folder(folder.clone());
        let _ = self.index.scan_folder(folder.clone());
        self.session.read(cx).renew_smart_previews(folder.clone());
        self.show(source, Shown::Folder(folder), cx);
    }

    fn show(&mut self, source: CatalogSource, shown: Shown, cx: &mut Context<Self>) {
        self.active_query = IndexQuery::default();
        self.active_smart_collection = None;
        self.pending_query = None;
        self.previous_source = None;
        self.error = self.coordinator.show(source).err();
        self.file.shown = Some(shown);
        self.save();
        cx.notify();
    }

    /// Show what was shown last time.
    pub fn restore(&mut self, cx: &mut Context<Self>) {
        match self.file.shown.clone() {
            Some(Shown::Folder(folder)) => {
                let expand = |tree: &mut FolderTree| {
                    if tree.reveal(&folder) {
                        tree.expand(&folder);
                    }
                };
                self.change_tree(expand, cx);
                self.show_folder(folder, cx);
            }
            Some(Shown::Album(name)) => {
                self.change_album_tree(|tree, albums| tree.expand(&name, albums), cx);
                self.show_album(&name, cx);
            }
            Some(Shown::SmartCollection(name)) => {
                self.show_smart_collection(&name, cx);
            }
            None => {}
        }
    }

    fn photo_opened(&mut self, photo: &rohditor_sidecar::PhotoId, cx: &mut Context<Self>) {
        self.state.selection.set_open(photo);
        let path = photo.path();
        self.change_tree(
            |tree| {
                tree.reveal(path);
                tree.set_cursor(path);
            },
            cx,
        );
        let shown = self.shows(photo);
        let parent = path.parent();
        if !shown && let Some(folder) = parent.filter(|folder| !folder.as_os_str().is_empty()) {
            self.show_folder(folder.to_path_buf(), cx);
        }
    }

    /// Whether what was last asked to be shown holds `photo`. The catalog may
    /// still show what was before.
    fn shows(&self, photo: &rohditor_sidecar::PhotoId) -> bool {
        if let Some(source) = self.catalog.source()
            && matches!(
                source,
                CatalogSource::Search { .. } | CatalogSource::SmartCollection { .. }
            )
        {
            return source.contains(photo);
        }
        match &self.file.shown {
            Some(Shown::Folder(folder)) => photo.path().parent() == Some(folder),
            Some(Shown::Album(name)) => self
                .albums
                .get(name)
                .is_some_and(|album| album.photos().iter().any(|item| item == photo)),
            Some(Shown::SmartCollection(_)) => self
                .catalog
                .source()
                .is_some_and(|source| source.contains(photo)),
            None => false,
        }
    }

    /// Remember the roots and what is shown, if that changed.
    fn save(&mut self) {
        let Some(config) = &self.config else {
            return;
        };
        self.file.roots = self.tree.roots().to_vec();
        if self.file == self.saved {
            return;
        }
        match library_file::store(config, &self.file) {
            Ok(()) => self.saved = self.file.clone(),
            Err(error) => {
                self.error = Some(format!("The folders could not be remembered: {error}"));
            }
        }
    }

    /// The photos on screen.
    fn visible_photos(&self) -> HashSet<rohditor_sidecar::PhotoId> {
        let (start, end) = self.visible.unwrap_or_default();
        let shown = self.state.ids(&self.catalog).into_iter().skip(start);
        shown.take(end.saturating_sub(start)).collect()
    }

    /// Process what arrived since the last call and decode thumbnails that are due.
    pub fn tick(&mut self, cx: &mut Context<Self>) {
        self.tick_index(cx);
        for event in self.coordinator.try_events() {
            match event {
                CatalogEvent::FolderListed { folder, result } => {
                    self.tree.folder_listed(folder, result);
                }
                event => self.catalog.apply_event(event),
            }
        }
        self.state.begin_frame();
        self.state.sync(&self.catalog);
        self.coordinator.set_visible(self.visible_photos());
        if let Some(visible) = self.visible {
            let retired = &self.retired;
            self.state
                .fill_textures(&self.catalog, visible, |_, thumbnail| {
                    AtlasImage::from_rgb(thumbnail.width, thumbnail.height, &thumbnail.rgb, retired)
                        .expect("a decoded thumbnail's pixels match its dimensions")
                });
        }
        // Decoding is spread over ticks and has no wake-up of its own.
        let pending = self.visible.is_some() && self.state.decode_pending();
        self.timer = pending.then(|| {
            cx.spawn(async move |this, cx| {
                cx.background_executor()
                    .timer(Duration::from_millis(16))
                    .await;
                // Gone only while the application quits.
                let _ = this.update(cx, Self::tick);
            })
        });
        self.retired.remove_from_atlas(cx);
        cx.notify();
    }
}
