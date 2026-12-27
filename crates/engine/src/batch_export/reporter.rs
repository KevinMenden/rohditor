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

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use super::*;
    use crate::batch_export::{BatchStage, FileOutcome};

    fn started(index: usize) -> BatchEvent {
        BatchEvent::FileStarted {
            index,
            total: 2,
            source: PathBuf::from("photo.arw"),
        }
    }

    fn finished(index: usize) -> BatchEvent {
        BatchEvent::FileFinished {
            index,
            report: FileReport {
                source: PathBuf::from("photo.arw"),
                outcome: FileOutcome::SkippedExisting {
                    destination: PathBuf::from(format!("{index}.jpg")),
                },
            },
        }
    }

    /// The events and the number of finished photos when the second photo is started before the
    /// first one is written.
    fn report_two(cancelled_while_writing: bool) -> (Vec<BatchEvent>, usize) {
        let cancel = AtomicBool::new(false);
        let mut events = Vec::new();
        let mut emit = |event| events.push(event);
        let reporter = Reporter::new(&mut emit, &cancel);
        reporter.report(started(0));
        reporter.writing();
        reporter.report(started(1));
        cancel.store(cancelled_while_writing, Ordering::Relaxed);
        reporter.written(finished(0));
        reporter.report(BatchEvent::FileProgress {
            index: 1,
            stage: BatchStage::Developing,
        });
        reporter.report(finished(1));
        let files = reporter.into_files().len();
        (events, files)
    }

    #[test]
    fn events_wait_for_the_photo_being_written() {
        let (events, files) = report_two(false);
        let progress = BatchEvent::FileProgress {
            index: 1,
            stage: BatchStage::Developing,
        };
        assert_eq!(
            events,
            [started(0), finished(0), started(1), progress, finished(1)]
        );
        assert_eq!(files, 2);
    }

    #[test]
    fn a_cancel_while_writing_reports_that_photo_and_drops_the_next() {
        let (events, files) = report_two(true);
        assert_eq!(events, [started(0), finished(0)]);
        assert_eq!(files, 1);
    }
}
