//! Keeps the events of a batch in photo order while two photos are in work.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Mutex, MutexGuard, PoisonError};

use super::{BatchEvent, FileReport};

/// Reports to the frontend as if the photos ran one after another: what happens to a photo while
/// the one before it is still being written is held back until that one is finished.
pub(super) struct Reporter<'a> {
    state: Mutex<State<'a>>,
    cancel: &'a AtomicBool,
}

struct State<'a> {
    emit: &'a mut (dyn FnMut(BatchEvent) + Send),
    /// The photos reported as finished.
    files: Vec<FileReport>,
    writing: bool,
    /// Events of the photos after the one being written.
    held_back: Vec<BatchEvent>,
    /// A photo finished after the batch was cancelled: nothing after it is reported.
    ended: bool,
}

impl<'a> Reporter<'a> {
    pub(super) fn new(
        emit: &'a mut (dyn FnMut(BatchEvent) + Send),
        cancel: &'a AtomicBool,
    ) -> Self {
        Self {
            state: Mutex::new(State {
                emit,
                files: Vec::new(),
                writing: false,
                held_back: Vec::new(),
                ended: false,
            }),
            cancel,
        }
    }

    /// Report an event of the photo being developed.
    pub(super) fn report(&self, event: BatchEvent) {
        let mut state = self.state();
        if state.writing {
            state.held_back.push(event);
        } else {
            state.deliver(event, self.cancel);
        }
    }

    /// The photo reported last is being written: hold back what comes until [`Self::written`].
    pub(super) fn writing(&self) {
        self.state().writing = true;
    }

    /// The photo being written is finished, as `event` says.
    pub(super) fn written(&self, event: BatchEvent) {
        let mut state = self.state();
        state.writing = false;
        state.deliver(event, self.cancel);
        for event in std::mem::take(&mut state.held_back) {
            state.deliver(event, self.cancel);
        }
    }

    /// The finished photos, in order.
    pub(super) fn into_files(self) -> Vec<FileReport> {
        (self.state.into_inner())
            .unwrap_or_else(PoisonError::into_inner)
            .files
    }

    fn state(&self) -> MutexGuard<'_, State<'a>> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

impl State<'_> {
    fn deliver(&mut self, event: BatchEvent, cancel: &AtomicBool) {
        if self.ended {
            return;
        }
        let finished = match &event {
            BatchEvent::FileFinished { report, .. } => {
                self.files.push(report.clone());
                true
            }
            _ => false,
        };
        (self.emit)(event);
        self.ended = finished && cancel.load(Ordering::Relaxed);
    }
}
