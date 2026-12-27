//! Writes edits to recipe sidecars, debounced while editing.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use anyhow::Result;
use gpui::{Context, EventEmitter};
use rohditor_edit::EditRecipe;
use rohditor_engine::disk_edit::DiskEdit;
use rohditor_engine::open_document::{OpenDocument, file_name};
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

/// The edits of a photo that is not open any more could not be saved, with what to tell the user.
pub struct SaveFailed(pub String);

impl EventEmitter<SaveFailed> for Session {}

pub struct Saves {
    worker: SaveWorker,
    /// Edits handed to the worker that are not on disk yet, by photo identity.
    queued: HashMap<PhotoId, QueuedSave>,
    /// The photo of each snapshot change that the worker has not finished.
    snapshot_changes: Vec<PhotoId>,
}

struct QueuedSave {
    job: SaveJob,
    /// Why the worker could not write it. The edits are kept, because only the app has them: the
    /// photo opens with them again, and they are tried again when it is closed.
    error: Option<String>,
}

/// What became of the saves that the worker finished.
#[derive(Default)]
pub struct SaveOutcome {
    pub written: Vec<WrittenSidecar>,
    /// The photos that are not open any more and could not be saved, with the reason.
    pub failed: Vec<(PhotoId, String)>,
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

    /// Edits of `id` that are not on disk yet, also when they could not be written.
    pub fn queued_recipe(&self, id: &PhotoId) -> Option<&EditRecipe> {
        self.queued.get(id).map(|save| &save.job.recipe)
    }

    /// What the queued save of `id` knows of the sidecar, for a document that starts from it.
    pub fn queued_disk_edit(&self, id: &PhotoId) -> Option<&DiskEdit> {
        self.queued.get(id).map(|save| &save.job.disk)
    }

    /// Whether saves are still on their way to disk. Failed ones are not: nothing is to be
    /// waited for.
    pub fn pending(&self) -> bool {
        self.queued.values().any(|save| save.error.is_none())
    }

    /// Why the edits of `id` could not be saved.
    pub fn failure(&self, id: &PhotoId) -> Option<&str> {
        self.queued.get(id)?.error.as_deref()
    }

    /// Says why `photos` cannot be read from their sidecars, if those lack edits that could not
    /// be saved.
    pub fn check_saved<'a>(
        &self,
        mut photos: impl Iterator<Item = &'a PhotoId>,
    ) -> Result<(), String> {
        let unsaved = photos.find_map(|photo| Some((photo, self.failure(photo)?)));
        unsaved.map_or(Ok(()), |(photo, reason)| Err(save_failure(photo, reason)))
    }

    /// Try the saves that failed again.
    pub fn retry(&mut self) {
        for save in self.queued.values_mut() {
            if save.error.is_some() && self.worker.enqueue(save.job.clone(), true).is_ok() {
                save.error = None;
            }
        }
    }

    /// Says why `id` cannot be deleted yet, if something is still being written for it.
    pub fn check_idle(&self, id: &PhotoId) -> Result<(), String> {
        let saving = self.queued.get(id).is_some_and(|save| save.error.is_none());
        if saving || self.changing_snapshots(id) {
            return Err("Its edits are still being saved, try again.".to_owned());
        }
        Ok(())
    }

    /// Forget the edits of `id`, which is deleted.
    pub fn forget(&mut self, id: &PhotoId) {
        self.queued.remove(id);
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
        // Undoing to the saved recipe while a save is in flight must still be written, and so
        // must edits that could not be, which a photo that is opened again starts from.
        let queued_needs_save = (self.queued.get(&id)).is_some_and(|save| {
            save.error.is_some() || save.job.recipe != *document.edits.recipe()
        });
        if !document.is_dirty() && !queued_needs_save {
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
            job: job.clone(),
            error: None,
        };
        match self.worker.enqueue(job, true) {
            Ok(()) => {
                self.queued.insert(id, queued);
            }
            Err(error) => document.error = Some(format!("Could not save edits: {error}")),
        }
    }

    /// `document` is the open photo, which may not be the one that was saved.
    pub fn process_results(&mut self, mut document: Option<&mut OpenDocument>) -> SaveOutcome {
        let mut outcome = SaveOutcome::default();
        for result in self.worker.try_results() {
            let id = result.photo_id();
            let latest = self.queued.get_mut(&id).filter(|queued| {
                queued.job.revision == result.revision && queued.job.recipe == result.recipe
            });
            let open = document.as_deref_mut().filter(|open| open.photo_id() == id);
            match result.result {
                Ok(written) => {
                    if latest.is_some() {
                        self.queued.remove(&id);
                    }
                    if let Some(open) = open {
                        open.edits
                            .mark_saved_if_current(result.revision, &result.recipe);
                    }
                    outcome.written.push(WrittenSidecar {
                        photo: id,
                        kept_other: written.kept_other,
                    });
                }
                Err(error) => {
                    let is_latest = latest.is_some();
                    if let Some(latest) = latest {
                        latest.error = Some(error.clone());
                    }
                    match open {
                        // It was closed and opened again before this save failed.
                        Some(open) if is_latest && open.id != result.document_id => {
                            open.mark_unsaved();
                            open.error = Some(format!("Could not save edits: {error}"));
                        }
                        Some(open) => open.error = Some(format!("Could not save edits: {error}")),
                        None => outcome.failed.push((id, error)),
                    }
                }
            }
        }
        outcome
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

    /// Finish the queued saves, and give those that failed a last try.
    pub fn shut_down(&mut self) {
        self.retry();
        self.worker.shutdown();
    }
}

/// What to tell the user about edits of `photo` that could not be saved.
fn save_failure(photo: &PhotoId, reason: &str) -> String {
    let name = file_name(photo.path());
    format!("The edits of {name} could not be saved: {reason}")
}

impl Session {
    /// Mark the edits that arrived on disk as saved, show the snapshot changes that did, and
    /// announce them.
    pub(super) fn process_saves(&mut self, cx: &mut Context<Self>) {
        let SaveOutcome { written, failed } = self.saves.process_results(self.document.as_mut());
        for (photo, reason) in failed {
            cx.emit(SaveFailed(save_failure(&photo, &reason)));
        }
        // Their lists can be older than the snapshots that the saves kept, so they come first.
        self.process_snapshot_results(cx);
        for written in written {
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

    /// [`Self::refresh_smart_preview`] for the open photo, once it is decoded. While the noise
    /// estimate of a new photo is under way this does nothing, because the writer would measure the
    /// noise a second time; the end of the estimate calls it again.
    pub(super) fn refresh_open_smart_preview(&self) {
        if let Some(document) = &self.document
            && document.frame.is_some()
            && !document.awaits_default_noise()
        {
            self.refresh_smart_preview(&document.path);
        }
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
        self.smart_previews.refresh(
            raw_file.to_owned(),
            frame,
            settings.render_options(),
            settings.auto_noise_reduction(),
        );
    }

    /// Have the outdated smart previews of `folder` written again if the user wants smart previews.
    /// Called when the folder is shown and when the setting is turned on.
    pub fn renew_smart_previews(&self, folder: PathBuf) {
        let settings = &self.renderer.settings;
        if settings.write_smart_previews() {
            self.smart_previews.renew_outdated(
                folder,
                settings.render_options(),
                settings.auto_noise_reduction(),
            );
        }
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;
    use std::thread;

    use rohditor_core::default_recipe;
    use rohditor_sidecar::load_recipe;

    use super::*;

    fn document(id: u64, path: PathBuf, recipe: EditRecipe) -> OpenDocument {
        OpenDocument::opening(id, path, recipe, None)
    }

    fn expose(document: &mut OpenDocument, exposure_ev: f32) {
        let mut recipe = document.edits.recipe().clone();
        recipe.light.exposure_ev = exposure_ev;
        assert!(document.edits.set_discrete(recipe));
    }

    /// What became of the save that is in flight.
    fn finish(saves: &mut Saves, mut document: Option<&mut OpenDocument>) -> SaveOutcome {
        let deadline = Instant::now() + Duration::from_secs(30);
        loop {
            let outcome = saves.process_results(document.as_deref_mut());
            if !outcome.written.is_empty() || !saves.pending() {
                return outcome;
            }
            assert!(Instant::now() < deadline, "the save did not finish");
            thread::sleep(Duration::from_millis(2));
        }
    }

    #[test]
    fn a_failed_save_is_reported_holds_nothing_up_and_is_tried_again() {
        let scratch = tempfile::tempdir().expect("scratch folder");
        // A file in place of the folder, so nothing can be written there.
        let folder = scratch.path().join("card");
        std::fs::write(&folder, b"").expect("file");
        let mut saves = Saves::start(Arc::new(|| ())).expect("start saving");
        let mut edited = document(1, folder.join("a.ARW"), default_recipe(None));
        let photo = edited.photo_id();
        expose(&mut edited, 0.5);

        saves.save(&mut edited);
        finish(&mut saves, Some(&mut edited));
        assert!(edited.error.is_some() && edited.is_dirty());
        assert!(!saves.pending(), "an export would wait forever");
        assert!(saves.check_saved([&photo].into_iter()).is_err());
        let other = PhotoId::original(folder.join("b.ARW"));
        assert!(saves.check_saved([&other].into_iter()).is_ok());

        // Closing the photo tries again. Nothing else would tell that it failed.
        saves.save(&mut edited);
        let outcome = finish(&mut saves, None);
        assert_eq!(outcome.failed.len(), 1);

        // Opened again, the photo has its edits and nothing to change.
        let recipe = saves.queued_recipe(&photo).expect("kept").clone();
        assert_eq!(recipe.light.exposure_ev, 0.5);
        let mut reopened = document(2, folder.join("a.ARW"), recipe.clone());
        saves.save(&mut reopened);
        finish(
            &mut saves,
            Some(&mut document(3, folder.join("b.ARW"), recipe.clone())),
        );
        let mut reopened = document(4, folder.join("a.ARW"), recipe.clone());
        saves.retry();
        finish(&mut saves, Some(&mut reopened));
        assert!(reopened.is_dirty() && reopened.error.is_some());
        std::fs::remove_file(&folder).expect("remove the file");
        saves.save(&mut reopened);
        assert_eq!(finish(&mut saves, Some(&mut reopened)).written.len(), 1);
        assert!(saves.queued_recipe(&photo).is_none());
        assert_eq!(load_recipe(&photo).expect("load"), Some(recipe));
    }

    #[test]
    fn a_photo_can_be_deleted_once_nothing_is_written_for_it() {
        let scratch = tempfile::tempdir().expect("scratch folder");
        let folder = scratch.path().join("card");
        let mut saves = Saves::start(Arc::new(|| ())).expect("start saving");
        let mut edited = document(1, folder.join("a.ARW"), default_recipe(None));
        let photo = edited.photo_id();
        expose(&mut edited, 0.5);
        saves.save(&mut edited);
        assert!(saves.check_idle(&photo).is_err(), "the save would follow");
        finish(&mut saves, None);
        assert!(saves.check_idle(&photo).is_ok());
    }
}
