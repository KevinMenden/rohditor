//! Saving edits in the background: a writer thread over the sidecar format of
//! `rohditor-sidecar`, with a debounce for recipes. It also makes the changes to a photo's
//! snapshots (`snapshots`).

mod snapshots;

use std::collections::HashMap;
use std::io;
use std::path::PathBuf;
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use rohditor_edit::EditRecipe;
use rohditor_sidecar::{PhotoId, SavedRecipe};

pub use snapshots::{SnapshotChange, SnapshotResult};

use crate::disk_edit::DiskEdit;
use crate::wake::{EventSink, WakeFn};

const AUTOSAVE_DEBOUNCE: Duration = Duration::from_millis(250);

/// A complete, immutable recipe snapshot handed to the persistence thread.
#[derive(Debug, Clone)]
pub struct SaveJob {
    pub document_id: u64,
    pub revision: u64,
    pub source: PathBuf,
    pub copy: Option<u32>,
    pub recipe: EditRecipe,
    /// What the document knows of the sidecar.
    pub disk: DiskEdit,
}

impl SaveJob {
    pub fn photo_id(&self) -> PhotoId {
        PhotoId::from_copy(self.source.clone(), self.copy)
    }
}

#[derive(Debug)]
pub struct SaveResult {
    pub document_id: u64,
    pub revision: u64,
    pub source: PathBuf,
    pub copy: Option<u32>,
    pub recipe: EditRecipe,
    pub result: Result<SavedRecipe, String>,
}

impl SaveResult {
    pub fn photo_id(&self) -> PhotoId {
        PhotoId::from_copy(self.source.clone(), self.copy)
    }
}

enum SaveCommand {
    Save {
        job: Box<SaveJob>,
        immediate: bool,
    },
    ChangeSnapshots {
        photo: PhotoId,
        change: SnapshotChange,
    },
    Shutdown,
}

struct PendingSave {
    job: SaveJob,
    due: Instant,
}

/// Debounced, newest-wins sidecar writer. It deliberately has no UI or image
/// processing dependencies; it wakes the application, which then takes the results.
pub struct SaveWorker {
    requests: Option<Sender<SaveCommand>>,
    results: Receiver<SaveResult>,
    snapshot_results: Receiver<SnapshotResult>,
    worker: Option<JoinHandle<()>>,
}

impl SaveWorker {
    /// `wake` is called for every result.
    pub fn new(wake: WakeFn) -> io::Result<Self> {
        let (request_sender, request_receiver) = mpsc::channel();
        let (result_sender, results) = mpsc::channel();
        let (snapshot_sender, snapshot_results) = mpsc::channel();
        let sinks = ResultSinks {
            saves: EventSink::new(result_sender, wake.clone()),
            snapshots: EventSink::new(snapshot_sender, wake),
        };
        let worker = thread::Builder::new()
            .name("rohditor-recipe-writer".to_owned())
            .spawn(move || save_worker_loop(request_receiver, sinks))?;
        Ok(Self {
            requests: Some(request_sender),
            results,
            snapshot_results,
            worker: Some(worker),
        })
    }

    pub fn enqueue(&self, job: SaveJob, immediate: bool) -> Result<(), String> {
        self.send(SaveCommand::Save {
            job: Box::new(job),
            immediate,
        })
    }

    /// Change the stored snapshots of `photo`, after the changes requested before.
    pub fn change_snapshots(&self, photo: PhotoId, change: SnapshotChange) -> Result<(), String> {
        self.send(SaveCommand::ChangeSnapshots { photo, change })
    }

    fn send(&self, command: SaveCommand) -> Result<(), String> {
        self.requests
            .as_ref()
            .ok_or_else(|| "recipe save worker is stopped".to_owned())?
            .send(command)
            .map_err(|_| "recipe save worker stopped unexpectedly".to_owned())
    }

    pub fn try_results(&self) -> impl Iterator<Item = SaveResult> + '_ {
        self.results.try_iter()
    }

    /// The finished snapshot changes, in the order they were requested.
    pub fn try_snapshot_results(&self) -> impl Iterator<Item = SnapshotResult> + '_ {
        self.snapshot_results.try_iter()
    }

    pub fn shutdown(&mut self) {
        if let Some(requests) = self.requests.take() {
            drop(requests.send(SaveCommand::Shutdown));
        }
        if let Some(worker) = self.worker.take() {
            drop(worker.join());
        }
    }
}

impl Drop for SaveWorker {
    fn drop(&mut self) {
        self.shutdown();
    }
}

/// Where the worker reports what it wrote.
struct ResultSinks {
    saves: EventSink<SaveResult>,
    snapshots: EventSink<SnapshotResult>,
}

fn save_worker_loop(receiver: Receiver<SaveCommand>, results: ResultSinks) {
    let mut pending = HashMap::<PhotoId, PendingSave>::new();
    loop {
        if pending.is_empty() {
            match receiver.recv() {
                Ok(SaveCommand::Save { job, immediate }) => {
                    queue_save(&mut pending, *job, immediate);
                }
                Ok(SaveCommand::ChangeSnapshots { photo, change }) => {
                    results.snapshots.send(change.write(photo));
                }
                Ok(SaveCommand::Shutdown) | Err(_) => break,
            }
            continue;
        }

        let now = Instant::now();
        let next_due = pending.values().map(|save| save.due).min().unwrap_or(now);
        let timeout = next_due.saturating_duration_since(now);
        match receiver.recv_timeout(timeout) {
            Ok(SaveCommand::Save { job, immediate }) => {
                queue_save(&mut pending, *job, immediate);
            }
            Ok(SaveCommand::ChangeSnapshots { photo, change }) => {
                results.snapshots.send(change.write(photo));
            }
            Ok(SaveCommand::Shutdown) | Err(RecvTimeoutError::Disconnected) => {
                flush_pending(&mut pending, &results.saves);
                break;
            }
            Err(RecvTimeoutError::Timeout) => flush_due(&mut pending, &results.saves),
        }
    }
}

fn queue_save(pending: &mut HashMap<PhotoId, PendingSave>, job: SaveJob, immediate: bool) {
    let due = if immediate {
        Instant::now()
    } else {
        Instant::now() + AUTOSAVE_DEBOUNCE
    };
    pending.insert(job.photo_id(), PendingSave { job, due });
}

fn flush_due(pending: &mut HashMap<PhotoId, PendingSave>, results: &EventSink<SaveResult>) {
    let now = Instant::now();
    let due_ids = pending
        .iter()
        .filter(|(_, save)| save.due <= now)
        .map(|(id, _)| id.clone())
        .collect::<Vec<_>>();
    for id in due_ids {
        if let Some(save) = pending.remove(&id) {
            write_save(save.job, results);
        }
    }
}

fn flush_pending(pending: &mut HashMap<PhotoId, PendingSave>, results: &EventSink<SaveResult>) {
    let saves = pending
        .drain()
        .map(|(_, save)| save.job)
        .collect::<Vec<_>>();
    for job in saves {
        write_save(job, results);
    }
}

fn write_save(job: SaveJob, results: &EventSink<SaveResult>) {
    let result = (job.disk)
        .save(&job.photo_id(), &job.recipe)
        .map_err(|error| error.to_string());
    results.send(SaveResult {
        document_id: job.document_id,
        revision: job.revision,
        source: job.source,
        copy: job.copy,
        recipe: job.recipe,
        result,
    });
}

#[cfg(test)]
mod tests {
    use rohditor_sidecar::{load_recipe, load_snapshots};

    use super::*;
    use crate::wake::noop;

    #[test]
    fn background_writer_flushes_the_newest_snapshot_on_shutdown() {
        let directory = tempfile::tempdir().expect("scratch folder");
        let source = directory.path().join("photo.ARW");
        let mut first = EditRecipe::default();
        first.light.exposure_ev = 0.5;
        let mut second = first.clone();
        second.light.exposure_ev = 1.0;
        let mut copy_recipe = first.clone();
        copy_recipe.light.exposure_ev = -0.75;
        let disk = DiskEdit::default();
        let mut worker = SaveWorker::new(noop()).expect("start save worker");
        worker
            .enqueue(
                SaveJob {
                    document_id: 1,
                    revision: 1,
                    source: source.clone(),
                    copy: None,
                    recipe: first,
                    disk: disk.clone(),
                },
                true,
            )
            .expect("queue first save");
        worker
            .enqueue(
                SaveJob {
                    document_id: 1,
                    revision: 2,
                    source: source.clone(),
                    copy: None,
                    recipe: second.clone(),
                    disk,
                },
                true,
            )
            .expect("queue second save");
        worker
            .enqueue(
                SaveJob {
                    document_id: 2,
                    revision: 1,
                    source: source.clone(),
                    copy: Some(2),
                    recipe: copy_recipe.clone(),
                    disk: DiskEdit::default(),
                },
                true,
            )
            .expect("queue copy save");
        worker.shutdown();
        assert_eq!(
            load_recipe(&PhotoId::original(&source)).expect("load saved recipe"),
            Some(second)
        );
        assert_eq!(
            load_recipe(&PhotoId::virtual_copy(&source, 2)).expect("load saved copy recipe"),
            Some(copy_recipe)
        );
        // Neither save took the one before for somebody else's.
        let snapshots = load_snapshots(&PhotoId::original(&source)).expect("load snapshots");
        assert!(snapshots.snapshots.is_empty());
    }
}
