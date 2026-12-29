//! Notices when somebody else changes the sidecar of the open photo, or leaves a **Conflict copy**
//! beside it.
//!
//! It asks for the modification times of the file and its folder once a second instead of using
//! the operating system's file events: that is cheap, needs no dependency, and also works on cloud
//! and network folders, which often send no events for changes made elsewhere.

use std::io;
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender};
use std::thread::{self, JoinHandle};
use std::time::Duration;

use rohditor_sidecar::PhotoId;

use crate::WakeFn;
use crate::disk_edit::{DiskEdit, WatchedSidecar};

const INTERVAL: Duration = Duration::from_secs(1);

/// Watches one sidecar at a time on a thread of its own, which sleeps while no photo is open.
/// The frontend is woken when there is something to do for
/// [`OpenDocument::load_disk_change`](crate::open_document::OpenDocument::load_disk_change), or when
/// [`OpenDocument::conflict_copies`](crate::open_document::OpenDocument::conflict_copies) changed.
pub struct SidecarWatcher {
    requests: Option<Sender<Option<WatchedSidecar>>>,
    worker: Option<JoinHandle<()>>,
}

impl SidecarWatcher {
    /// # Errors
    ///
    /// When the thread cannot be started.
    pub fn start(wake: WakeFn) -> io::Result<Self> {
        let (requests, receiver) = mpsc::channel();
        let worker = thread::Builder::new()
            .name("rohditor-sidecar-watcher".to_owned())
            .spawn(move || run(&receiver, &wake))?;
        Ok(Self {
            requests: Some(requests),
            worker: Some(worker),
        })
    }

    /// Watch the sidecar of `photo` instead of the one before. `disk` is its document's.
    pub fn watch(&self, photo: PhotoId, disk: DiskEdit) {
        self.request(Some(WatchedSidecar::new(photo, disk)));
    }

    /// Watch nothing until the next [`Self::watch`].
    pub fn stop_watching(&self) {
        self.request(None);
    }

    fn request(&self, watched: Option<WatchedSidecar>) {
        if let Some(requests) = &self.requests {
            // A watcher that died only means that changes go unnoticed until the next save.
            let _ = requests.send(watched);
        }
    }

    pub fn shut_down(&mut self) {
        self.requests = None;
        if let Some(worker) = self.worker.take() {
            drop(worker.join());
        }
    }
}

impl Drop for SidecarWatcher {
    fn drop(&mut self) {
        self.shut_down();
    }
}

fn run(requests: &Receiver<Option<WatchedSidecar>>, wake: &WakeFn) {
    let mut watched: Option<WatchedSidecar> = None;
    loop {
        let request = if watched.is_some() {
            requests.recv_timeout(INTERVAL)
        } else {
            requests.recv().map_err(RecvTimeoutError::from)
        };
        match request {
            Ok(next) => watched = next,
            Err(RecvTimeoutError::Disconnected) => break,
            Err(RecvTimeoutError::Timeout) => {}
        }
        // Also at once for a new photo, whose conflict copies nobody has counted yet.
        if watched.as_mut().is_some_and(WatchedSidecar::check) {
            wake();
        }
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use rohditor_edit::EditRecipe;
    use rohditor_sidecar::save_recipe;

    use super::*;

    #[test]
    fn the_frontend_is_woken_for_a_changed_edit() {
        let folder = tempfile::tempdir().expect("scratch folder");
        let photo = PhotoId::original(folder.path().join("photo.ARW"));
        let (woken, wakes) = mpsc::channel();
        let watcher = SidecarWatcher::start(Arc::new(move || {
            let _ = woken.send(());
        }))
        .expect("start the watcher");
        let disk = DiskEdit::default();
        watcher.watch(photo.clone(), disk.clone());
        save_recipe(&photo, &EditRecipe::default()).expect("save");
        wakes
            .recv_timeout(Duration::from_secs(30))
            .expect("a wake-up");
        assert!(disk.take_found().is_some());

        watcher.stop_watching();
        let mut other = EditRecipe::default();
        other.light.exposure_ev = 1.0;
        save_recipe(&photo, &other).expect("save");
        assert!(wakes.recv_timeout(INTERVAL * 2).is_err());
    }
}
