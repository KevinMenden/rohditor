//! The catalog thread: scans, folder listings and thumbnails.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::{Arc, mpsc};

use rohditor_catalog::{
    CachedThumbnail, CatalogEntry, EditFingerprint, GeneratedThumbnail, ScanError, ScannedFile,
    Thumbnail, ThumbnailCache, ThumbnailGenerator, ThumbnailOptions, ThumbnailOutcome, list_folder,
    scan_folder, scan_photo_ids, scan_unsupported_raw,
};
use rohditor_core::CancellationToken;
use rohditor_edit::EditRecipe;
use rohditor_raw::{RawDecoder, RawError, RawSession};
use rohditor_sidecar::{PhotoId, SavedEdit};
use tracing::{info, warn};

use super::edited::{EditedThumbnailError, EditedThumbnails};
use super::interrupt::Interrupt;
use super::queue::{Shown, Step, ThumbnailQueue};
use super::{CatalogEvent, CatalogSource, ThumbnailResult};
use crate::luts::LutLibrary;
use crate::wake::EventSink;
use rohditor_sidecar::marks::PhotoMarks;

#[derive(Debug)]
pub(super) enum CatalogRequest {
    Show(CatalogSource),
    ListFolder(PathBuf),
    /// The photos on screen, whose thumbnails come first.
    SetVisible(HashSet<PhotoId>),
    SidecarSaved(PhotoId),
    LutsChanged,
    SetPaused(bool),
    Shutdown,
}

/// `ThumbnailGenerator` owns its decoder, so the shared worker decoder is
/// wrapped in a sized newtype that forwards to the trait object.
struct SharedDecoder(Arc<dyn RawDecoder>);

impl RawDecoder for SharedDecoder {
    fn open(&self, path: &Path) -> Result<Box<dyn RawSession>, RawError> {
        self.0.open(path)
    }
}

struct CatalogWorker {
    sink: EventSink<CatalogEvent>,
    generator: ThumbnailGenerator<SharedDecoder>,
    edited: EditedThumbnails,
    cache: Option<ThumbnailCache>,
    options: ThumbnailOptions,
    generation: u64,
    queue: ThumbnailQueue,
    paused: bool,
}

pub(super) fn catalog_worker_loop(
    requests: mpsc::Receiver<CatalogRequest>,
    sink: EventSink<CatalogEvent>,
    decoder: Arc<dyn RawDecoder>,
    cache: Option<ThumbnailCache>,
    luts: LutLibrary,
    interrupt: Interrupt,
) {
    let options = ThumbnailOptions::default();
    let mut worker = CatalogWorker {
        sink,
        generator: ThumbnailGenerator::new(SharedDecoder(Arc::clone(&decoder)), options),
        edited: EditedThumbnails::new(decoder, luts),
        cache,
        options,
        generation: 0,
        queue: ThumbnailQueue::default(),
        paused: false,
    };
    // One thumbnail at a time, so that requests take effect between photos.
    loop {
        let cancellation = interrupt.arm();
        while let Ok(request) = requests.try_recv() {
            if !worker.handle_request(request) {
                return;
            }
        }
        let next = if worker.paused {
            None
        } else {
            worker.queue.next()
        };
        match next {
            Some((index, step)) => worker.work_on(index, step, &cancellation),
            None => {
                let handled = requests
                    .recv()
                    .map(|request| worker.handle_request(request));
                if handled != Ok(true) {
                    return;
                }
            }
        }
    }
}

impl CatalogWorker {
    /// Returns `false` once the worker should stop.
    fn handle_request(&mut self, request: CatalogRequest) -> bool {
        match request {
            CatalogRequest::Show(source) => {
                self.start_scan(source);
                true
            }
            CatalogRequest::ListFolder(folder) => {
                let result = list_folder(&folder).map_err(|error| error.to_string());
                self.send(CatalogEvent::FolderListed { folder, result });
                true
            }
            CatalogRequest::SetVisible(photos) => {
                self.queue.set_visible(photos);
                true
            }
            CatalogRequest::SidecarSaved(photo) => {
                self.queue.refresh(&photo);
                true
            }
            CatalogRequest::LutsChanged => {
                self.queue.refresh_all();
                true
            }
            CatalogRequest::SetPaused(paused) => {
                self.paused = paused;
                true
            }
            CatalogRequest::Shutdown => false,
        }
    }

    fn start_scan(&mut self, source: CatalogSource) {
        self.generation += 1;
        self.queue.replace([]);
        let generation = self.generation;
        self.send(CatalogEvent::ScanStarted {
            generation,
            source: source.clone(),
        });
        let files = match &source {
            CatalogSource::Folder(folder) => self.scan_folder(folder),
            CatalogSource::Album { photos, .. }
            | CatalogSource::Search { photos, .. }
            | CatalogSource::SmartCollection { photos, .. } => Ok(scan_photo_ids(photos)),
        };
        match files {
            Ok(files) => {
                let entries: Vec<_> = files
                    .iter()
                    .filter_map(ScannedFile::entry)
                    .cloned()
                    .collect();
                let marks = read_marks(&entries);
                self.queue.replace(entries);
                // Before the entries, which end the scan: an empty folder must never show
                // "no RAW files" for a moment before it learns about the unsupported ones.
                if let CatalogSource::Folder(folder) = &source {
                    // Only a hint; a folder that cannot be listed twice just shows none.
                    let formats = scan_unsupported_raw(folder).unwrap_or_default();
                    self.send(CatalogEvent::ScanUnsupported {
                        generation,
                        formats,
                    });
                }
                self.send(CatalogEvent::ScanEntries {
                    generation,
                    files,
                    marks,
                });
            }
            Err(error) => self.send(CatalogEvent::ScanFailed {
                generation,
                reason: error.to_string(),
            }),
        }
    }

    fn scan_folder(&self, folder: &Path) -> Result<Vec<ScannedFile>, ScanError> {
        let entries = scan_folder(folder)?;
        // Only a folder scan knows all of a folder's photos. An album does not,
        // so it must not clean up.
        if let Some(cache) = &self.cache {
            let removed = cache.cleanup_folder(folder, &entries);
            if removed > 0 {
                info!(
                    removed,
                    folder = %folder.display(),
                    "removed stale catalog thumbnails"
                );
            }
        }
        Ok(entries.into_iter().map(ScannedFile::Found).collect())
    }

    fn send(&self, event: CatalogEvent) {
        self.sink.send(event);
    }

    fn work_on(&mut self, index: usize, step: Step, cancellation: &CancellationToken) {
        let photo = self.queue.photo(index);
        let Some((recipe, edit)) = self.read_edit(&photo.entry.id()) else {
            if photo.shown != Shown::Unedited {
                self.show_unedited(index);
            }
            return;
        };
        if photo.shown == Shown::Edited(edit.clone()) {
            return;
        }
        if let Some(cached) = self.load_cached(&photo.entry, Some(&edit)) {
            self.show_edited(index, edit, cached.thumbnail, cached.captured_at);
            return;
        }
        match step {
            Step::Load => {
                // Something to look at until the render is done. An earlier edit is closer to
                // it than the camera's picture.
                if photo.shown == Shown::Nothing {
                    self.show_unedited(index);
                }
                self.queue.push(index, Step::Render);
            }
            Step::Render => self.render(index, &recipe, edit, cancellation),
        }
    }

    /// The saved edit of a photo or virtual copy, as far as this version understands it. One that
    /// cannot be read shows it unedited.
    fn read_edit(&self, id: &PhotoId) -> Option<(EditRecipe, EditFingerprint)> {
        let edit = rohditor_sidecar::load_edit(id).unwrap_or_else(|error| {
            warn!(%error, "could not read the edit of a photo for its thumbnail");
            SavedEdit::default()
        });
        let recipe = edit.recipe?;
        match self.edited.fingerprint(&recipe) {
            Ok(edit) => Some((recipe, edit)),
            Err(error) => {
                warn!(%error, "could not identify the edit of a photo for its thumbnail");
                None
            }
        }
    }

    fn render(
        &mut self,
        index: usize,
        recipe: &EditRecipe,
        edit: EditFingerprint,
        cancellation: &CancellationToken,
    ) {
        let entry = &self.queue.photo(index).entry;
        let rendered = self
            .edited
            .render(entry.path(), recipe, self.options, cancellation);
        match rendered {
            Ok((thumbnail, captured_at)) => {
                self.store(entry, Some(&edit), &thumbnail, captured_at.as_deref());
                self.show_edited(index, edit, thumbnail, captured_at);
            }
            Err(EditedThumbnailError::Cancelled) => self.queue.push(index, Step::Render),
            Err(error) => warn!(
                %error,
                path = %entry.path().display(),
                "could not render the thumbnail of an edited photo"
            ),
        }
    }

    fn show_unedited(&mut self, index: usize) {
        let (outcome, captured_at) = self.generate(&self.queue.photo(index).entry);
        self.show(index, Shown::Unedited, outcome, captured_at);
    }

    fn show_edited(
        &mut self,
        index: usize,
        edit: EditFingerprint,
        thumbnail: Thumbnail,
        captured_at: Option<String>,
    ) {
        let outcome = ThumbnailResult::Ready(thumbnail);
        self.show(index, Shown::Edited(edit), outcome, captured_at);
    }

    fn show(
        &mut self,
        index: usize,
        shown: Shown,
        outcome: ThumbnailResult,
        captured_at: Option<String>,
    ) {
        self.queue.set_shown(index, shown);
        let entry = &self.queue.photo(index).entry;
        self.send(CatalogEvent::ThumbnailReady {
            generation: self.generation,
            id: entry.id(),
            identity: entry.source_identity(),
            outcome,
            captured_at,
        });
    }

    /// A cached thumbnail. A cache that cannot be read only costs making it again.
    fn load_cached(
        &self,
        entry: &CatalogEntry,
        edit: Option<&EditFingerprint>,
    ) -> Option<CachedThumbnail> {
        let cached = self.cache.as_ref()?.load(entry, self.options, edit);
        cached.unwrap_or_else(|error| {
            warn!(
                %error,
                path = %entry.path().display(),
                "catalog thumbnail cache read failed"
            );
            None
        })
    }

    fn store(
        &self,
        entry: &CatalogEntry,
        edit: Option<&EditFingerprint>,
        thumbnail: &Thumbnail,
        captured_at: Option<&str>,
    ) {
        if let Some(cache) = &self.cache
            && let Err(error) = cache.store(entry, self.options, edit, thumbnail, captured_at)
        {
            warn!(
                %error,
                path = %entry.path().display(),
                "catalog thumbnail cache write failed"
            );
        }
    }

    /// Cache-first thumbnail of the embedded preview; cache failures degrade
    /// to direct generation instead of blocking the catalog. Capture dates travel with
    /// the thumbnail, from either the cache or the fresh probe.
    fn generate(&self, entry: &CatalogEntry) -> (ThumbnailResult, Option<String>) {
        if let Some(cached) = self.load_cached(entry, None) {
            return (ThumbnailResult::Ready(cached.thumbnail), cached.captured_at);
        }
        match self.generator.generate(entry.path()) {
            Ok(GeneratedThumbnail {
                outcome: ThumbnailOutcome::Ready(thumbnail),
                captured_at,
            }) => {
                self.store(entry, None, &thumbnail, captured_at.as_deref());
                (ThumbnailResult::Ready(thumbnail), captured_at)
            }
            Ok(GeneratedThumbnail {
                outcome: ThumbnailOutcome::Placeholder(reason),
                captured_at,
            }) => (ThumbnailResult::Placeholder(reason), captured_at),
            Err(error) => (ThumbnailResult::Failed(error.to_string()), None),
        }
    }
}

/// The rating and color label of every marked photo or virtual copy, from its sidecar. A
/// sidecar that cannot be read shows its photo unmarked.
fn read_marks(entries: &[CatalogEntry]) -> HashMap<PhotoId, PhotoMarks> {
    let mut marks = HashMap::new();
    for entry in entries {
        let id = entry.id();
        match rohditor_sidecar::load_marks(&id) {
            Ok(found) if !found.is_unmarked() => {
                marks.insert(id, found);
            }
            Ok(_) => {}
            Err(error) => warn!(%error, "could not read the rating of a photo"),
        }
    }
    marks
}
