//! Writes edits to recipe sidecars, debounced while editing.

use std::collections::HashMap;
use std::path::Path;
use std::time::{Duration, Instant};

use anyhow::Result;
use rohditor_edit::EditRecipe;
use rohditor_engine::open_document::OpenDocument;
use rohditor_engine::persistence::{SaveJob, SaveWorker, SnapshotChange, SnapshotResult};
use rohditor_engine::wake::WakeFn;
use rohditor_sidecar::PhotoId;

use super::Session;

pub struct Saves {
    worker: SaveWorker,
    /// Recipes handed to the worker and not yet confirmed, by photo identity.
    queued: HashMap<PhotoId, (u64, EditRecipe)>,
    /// The photo of each snapshot change that the worker has not finished.
    snapshot_changes: Vec<PhotoId>,
}

impl Saves {
    /// `wake` is called when the worker finished something.
    pub fn start(wake: WakeFn) -> Result<Self> {
        Ok(Self {
            worker: SaveWorker::new(wake)?,
            queued: HashMap::new(),
            snapshot_changes: Vec::new(),
        })
    }

    /// Edits of `id` still on their way to disk.
    pub fn queued_recipe(&self, id: &PhotoId) -> Option<&EditRecipe> {
        self.queued.get(id).map(|(_, recipe)| recipe)
    }

    pub fn pending(&self) -> bool {
        !self.queued.is_empty()
    }

    /// Save when the debounce elapsed; returns when to ask again.
    pub fn autosave(&mut self, document: &mut OpenDocument) -> Option<Duration> {
        let now = Instant::now();
        document.autosave.observe(
            document.edits.revision(),
            document.edits.gesture_active(),
            now,
        );
        if document.autosave.take_due(now) {
            self.save(document);
            return None;
        }
        document.autosave.delay(now)
    }

    /// Hand unsaved edits to the worker, unless a newer version wrote the photo's sidecar.
    pub fn save(&mut self, document: &mut OpenDocument) {
        if document.read_only {
            return;
        }
        let id = document.photo_id();
        // Undoing to the saved recipe while a save is in flight must still be written.
        let queued_differs = self
            .queued_recipe(&id)
            .is_some_and(|recipe| recipe != document.edits.recipe());
        if !document.is_dirty() && !queued_differs {
            return;
        }
        let job = SaveJob {
            document_id: document.id,
            revision: document.edits.revision(),
            source: document.path.clone(),
            copy: document.copy,
            recipe: document.edits.recipe().clone(),
        };
        let queued = (job.revision, job.recipe.clone());
        match self.worker.enqueue(job, true) {
            Ok(()) => {
                self.queued.insert(id, queued);
            }
            Err(error) => document.error = Some(format!("Could not save edits: {error}")),
        }
    }

    /// `document` is the open photo, which may not be the one that was saved.
    /// Returns the photo identities whose sidecars were written successfully.
    pub fn process_results(&mut self, mut document: Option<&mut OpenDocument>) -> Vec<PhotoId> {
        let mut saved = Vec::new();
        for result in self.worker.try_results() {
            let id = result.photo_id();
            let confirmed = self
                .queued
                .get(&id)
                .is_some_and(|queued| *queued == (result.revision, result.recipe.clone()));
            if confirmed {
                self.queued.remove(&id);
            }
            if result.result.is_ok() {
                saved.push(id);
            }
            let Some(document) = document
                .as_deref_mut()
                .filter(|open| open.id == result.document_id)
            else {
                continue;
            };
            match result.result {
                Ok(_) => {
                    document
                        .edits
                        .mark_saved_if_current(result.revision, &result.recipe);
                }
                Err(error) => document.error = Some(format!("Could not save edits: {error}")),
            }
        }
        saved
    }

    /// Have the stored snapshots of `photo` changed.
    pub fn change_snapshots(
        &mut self,
        photo: PhotoId,
        change: SnapshotChange,
    ) -> Result<(), String> {
        self.worker.change_snapshots(photo.clone(), change)?;
        self.snapshot_changes.push(photo);
        Ok(())
    }

    /// Whether a change to the snapshots of `photo` is still on its way to disk.
    pub fn changing_snapshots(&self, photo: &PhotoId) -> bool {
        self.snapshot_changes.contains(photo)
    }

    /// The snapshot changes that finished since the last call.
    pub fn snapshot_results(&mut self) -> Vec<SnapshotResult> {
        let results: Vec<_> = self.worker.try_snapshot_results().collect();
        // The worker answers in order.
        self.snapshot_changes.drain(..results.len());
        results
    }

    /// Finish the queued saves.
    pub fn shut_down(&mut self) {
        self.worker.shutdown();
    }
}

impl Session {
    /// Have the smart preview of `raw_file` written if the user wants them and it is missing or
    /// out of date. Called when a photo was opened, its edit was saved or a setting changed.
    pub(super) fn refresh_smart_preview(&self, raw_file: &Path) {
        let settings = &self.renderer.settings;
        if !settings.write_smart_previews() {
            return;
        }
        let frame = self
            .document
            .as_ref()
            .filter(|document| document.path == raw_file)
            .and_then(|document| document.frame.as_ref());
        self.smart_previews
            .refresh(raw_file.to_owned(), frame, settings.demosaic());
    }
}
