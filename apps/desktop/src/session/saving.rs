//! Writes edits to recipe sidecars, debounced while editing.

use std::collections::HashMap;
use std::path::Path;
use std::time::{Duration, Instant};

use anyhow::Result;
use gpui::{Context, EventEmitter};
use rohditor_edit::EditRecipe;
use rohditor_engine::disk_edit::DiskEdit;
use rohditor_engine::open_document::OpenDocument;
use rohditor_engine::persistence::{SaveJob, SaveWorker, SnapshotChange, SnapshotResult};
use rohditor_engine::wake::WakeFn;
use rohditor_sidecar::PhotoId;

use super::{Session, SidecarSaved};

/// Somebody else, such as a cloud drive, changed the edit in a sidecar.
pub enum EditChangedOnDisk {
    /// It is the open photo's edit now, as one undo step.
    Loaded,
    /// The photo had unsaved edits. They were saved, and the other edit became a snapshot.
    KeptAsSnapshot(PhotoId),
}

impl EventEmitter<EditChangedOnDisk> for Session {}

pub struct Saves {
    worker: SaveWorker,
    /// Recipes handed to the worker and not yet confirmed, by photo identity.
    queued: HashMap<PhotoId, QueuedSave>,
    /// The photo of each snapshot change that the worker has not finished.
    snapshot_changes: Vec<PhotoId>,
}

struct QueuedSave {
    revision: u64,
    recipe: EditRecipe,
    disk: DiskEdit,
}

/// A sidecar that the worker wrote.
pub struct WrittenSidecar {
    pub photo: PhotoId,
    /// Somebody else had changed the edit in it, which is a snapshot now.
    pub kept_other: bool,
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
        self.queued.get(id).map(|save| &save.recipe)
    }

    /// What the queued save of `id` knows of the sidecar, for a document that starts from it.
    pub fn queued_disk_edit(&self, id: &PhotoId) -> Option<&DiskEdit> {
        self.queued.get(id).map(|save| &save.disk)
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
            disk: document.disk.clone(),
        };
        let queued = QueuedSave {
            revision: job.revision,
            recipe: job.recipe.clone(),
            disk: job.disk.clone(),
        };
        match self.worker.enqueue(job, true) {
            Ok(()) => {
                self.queued.insert(id, queued);
            }
            Err(error) => document.error = Some(format!("Could not save edits: {error}")),
        }
    }

    /// `document` is the open photo, which may not be the one that was saved.
    /// Returns the sidecars that were written successfully.
    pub fn process_results(
        &mut self,
        mut document: Option<&mut OpenDocument>,
    ) -> Vec<WrittenSidecar> {
        let mut saved = Vec::new();
        for result in self.worker.try_results() {
            let id = result.photo_id();
            let confirmed = self.queued.get(&id).is_some_and(|queued| {
                queued.revision == result.revision && queued.recipe == result.recipe
            });
            if confirmed {
                self.queued.remove(&id);
            }
            if let Ok(written) = &result.result {
                saved.push(WrittenSidecar {
                    photo: id,
                    kept_other: written.kept_other,
                });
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
    /// Mark the edits that arrived on disk as saved, show the snapshot changes that did, and
    /// announce them.
    pub(super) fn process_saves(&mut self, cx: &mut Context<Self>) {
        let saved = self.saves.process_results(self.document.as_mut());
        // Their lists can be older than the snapshots that the saves kept, so they come first.
        self.process_snapshot_results(cx);
        for written in saved {
            self.refresh_smart_preview(written.photo.path());
            if written.kept_other {
                if let Some(document) = self.document.as_mut()
                    && document.photo_id() == written.photo
                {
                    document.load_snapshots();
                }
                cx.emit(EditChangedOnDisk::KeptAsSnapshot(written.photo.clone()));
            }
            cx.emit(SidecarSaved(written.photo));
        }
    }

    /// Load the edit that somebody else saved in the open photo's sidecar, unless there is
    /// unsaved work.
    pub(super) fn load_disk_change(&mut self, cx: &mut Context<Self>) {
        let Some(document) = self.document.as_mut() else {
            return;
        };
        if !document.load_disk_change(&mut self.tool) {
            return;
        }
        let photo = document.photo_id();
        self.queue_preview();
        self.refresh_smart_preview(photo.path());
        cx.emit(EditChangedOnDisk::Loaded);
        cx.emit(SidecarSaved(photo));
    }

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
