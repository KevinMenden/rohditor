//! Bounded newest-wins preview scheduling, independent of RAW decoding and
//! export execution. Keeping this state machine isolated makes cancellation
//! and coalescing behavior testable without growing the worker implementation.
//!
//! Every preview lane (see [`PreviewLane`]) keeps at most one pending job, and
//! a newer job only replaces or cancels work of its own lane, so a comparison
//! render never cancels the edit's preview or the other way round. The worker
//! runs one job at a time and takes the edited lane first. An edit does preempt
//! a comparison job that is running: the comparison is the lower priority and
//! runs again afterwards, so a drag never waits for it.

use std::sync::{Mutex, MutexGuard, mpsc};

use rohditor_core::CancellationToken;

use super::{PreviewJob, PreviewQueueStats, WorkerRequest};
use crate::document::{PreviewLane, PreviewTicket};

#[derive(Debug)]
struct ActivePreview {
    ticket: PreviewTicket,
    cancellation: CancellationToken,
    /// A copy of a comparison job, kept so that it can run again when an edit
    /// preempts it. Dropped by every other kind of cancellation.
    rerun: Option<PreviewJob>,
    /// An edit cancelled the job to run first.
    preempted: bool,
}

impl ActivePreview {
    /// Cancel the job for good; returns whether that is a new cancellation request.
    fn cancel(&mut self) -> bool {
        self.rerun = None;
        self.signal()
    }

    /// Cancel the job to make room for an edit; the job runs again afterwards.
    fn preempt(&mut self) -> bool {
        let new = self.signal();
        if new {
            self.preempted = true;
        }
        new
    }

    fn signal(&self) -> bool {
        let new = !self.cancellation.is_cancelled();
        self.cancellation.cancel();
        new
    }
}

#[derive(Debug, Default)]
struct PreviewMailboxState {
    /// Indexed by [`PreviewLane::index`].
    pending: [Option<PreviewJob>; 2],
    active: Option<ActivePreview>,
    wake_queued: bool,
    stats: PreviewQueueStats,
}

impl PreviewMailboxState {
    fn count_cancellation(&mut self, new: bool) {
        if new {
            self.stats.cancellation_requests = self.stats.cancellation_requests.saturating_add(1);
        }
    }

    fn has_pending(&self) -> bool {
        self.pending.iter().any(Option::is_some)
    }
}

#[derive(Debug, Default)]
pub(super) struct PreviewMailbox {
    state: Mutex<PreviewMailboxState>,
}

pub(super) struct ScheduledPreview {
    pub(super) job: PreviewJob,
    pub(super) cancellation: CancellationToken,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum PreviewCompletion {
    Completed,
    Cancelled,
    Failed,
    /// Put off by the worker, which queues the job again itself.
    Deferred,
}

impl PreviewMailbox {
    pub(super) fn queue(
        &self,
        job: PreviewJob,
        requests: &mpsc::Sender<WorkerRequest>,
    ) -> Result<(), String> {
        let mut state = self.lock();
        state.stats.requested = state.stats.requested.saturating_add(1);
        let lane = job.ticket.lane;
        let document_id = job.ticket.document_id;

        // Work for another document is no longer wanted at all; work for this
        // document only when the new job supersedes it in the same lane.
        let superseded = |ticket: PreviewTicket| {
            ticket.document_id != document_id
                || (ticket.lane == lane && should_replace_preview(ticket, job.ticket))
        };
        let cancelled = state
            .active
            .as_mut()
            .filter(|active| superseded(active.ticket))
            .map(ActivePreview::cancel);
        if let Some(new) = cancelled {
            state.count_cancellation(new);
        }
        for other in PreviewLane::ALL.into_iter().filter(|other| *other != lane) {
            if state.pending[other.index()]
                .as_ref()
                .is_some_and(|pending| pending.ticket.document_id != document_id)
            {
                state.pending[other.index()] = None;
                state.stats.coalesced = state.stats.coalesced.saturating_add(1);
            }
        }

        let slot = &mut state.pending[lane.index()];
        if slot
            .as_ref()
            .is_none_or(|pending| superseded(pending.ticket))
        {
            if slot.replace(job).is_some() {
                state.stats.coalesced = state.stats.coalesced.saturating_add(1);
            }
        } else {
            state.stats.coalesced = state.stats.coalesced.saturating_add(1);
            return Ok(());
        }
        if lane == PreviewLane::Edited {
            // The edit goes first: a comparison running for the same document yields.
            let preempted = state
                .active
                .as_mut()
                .filter(|active| {
                    active.ticket.document_id == document_id
                        && active.ticket.lane == PreviewLane::Comparison
                })
                .map(ActivePreview::preempt);
            if let Some(new) = preempted {
                state.count_cancellation(new);
            }
        }

        if state.wake_queued {
            return Ok(());
        }
        state.wake_queued = true;
        drop(state);

        if requests.send(WorkerRequest::PreviewAvailable).is_err() {
            let mut state = self.lock();
            state.pending = Default::default();
            state.wake_queued = false;
            return Err("the background CPU worker stopped unexpectedly".to_owned());
        }
        Ok(())
    }

    /// The next job to run, the edited lane first. `more` is set when another
    /// job stays pending: the caller must then wake the worker once more.
    pub(super) fn take(&self) -> Option<(ScheduledPreview, bool)> {
        let mut state = self.lock();
        let job = PreviewLane::ALL
            .into_iter()
            .find_map(|lane| state.pending[lane.index()].take());
        let more = state.has_pending();
        state.wake_queued = more;
        let job = job?;
        let cancellation = CancellationToken::new();
        state.active = Some(ActivePreview {
            ticket: job.ticket,
            cancellation: cancellation.clone(),
            rerun: (job.ticket.lane == PreviewLane::Comparison).then(|| job.clone()),
            preempted: false,
        });
        Some((ScheduledPreview { job, cancellation }, more))
    }

    /// The worker is done with the job of `ticket`. Returns whether it queued
    /// the job again (a preempted comparison) and the caller must wake the
    /// worker for it.
    pub(super) fn finish(&self, ticket: PreviewTicket, completion: PreviewCompletion) -> bool {
        let mut state = self.lock();
        let rerun = if state
            .active
            .as_ref()
            .is_some_and(|active| active.ticket == ticket)
        {
            state
                .active
                .take()
                .filter(|active| active.preempted && completion == PreviewCompletion::Cancelled)
                .and_then(|active| active.rerun)
        } else {
            None
        };
        match completion {
            PreviewCompletion::Completed => {
                state.stats.completed = state.stats.completed.saturating_add(1);
            }
            PreviewCompletion::Cancelled => {
                state.stats.cancelled = state.stats.cancelled.saturating_add(1);
            }
            PreviewCompletion::Failed => {
                state.stats.failed = state.stats.failed.saturating_add(1);
            }
            PreviewCompletion::Deferred => {}
        }
        // A comparison queued meanwhile is newer than the preempted one.
        let slot = &mut state.pending[PreviewLane::Comparison.index()];
        match rerun {
            Some(job) if slot.is_none() => {
                *slot = Some(job);
                !std::mem::replace(&mut state.wake_queued, true)
            }
            _ => false,
        }
    }

    /// Drop and cancel the document's work in `lane`, or in every lane.
    pub(super) fn abandon(&self, document_id: u64, lane: Option<PreviewLane>) {
        let mut state = self.lock();
        let matches = |ticket: PreviewTicket| {
            ticket.document_id == document_id && lane.is_none_or(|lane| ticket.lane == lane)
        };
        for slot in 0..state.pending.len() {
            if state.pending[slot]
                .as_ref()
                .is_some_and(|job| matches(job.ticket))
            {
                state.pending[slot] = None;
                state.stats.coalesced = state.stats.coalesced.saturating_add(1);
            }
        }
        let cancelled = state
            .active
            .as_mut()
            .filter(|active| matches(active.ticket))
            .map(ActivePreview::cancel);
        if let Some(new) = cancelled {
            state.count_cancellation(new);
        }
    }

    pub(super) fn cancel_all(&self) {
        let mut state = self.lock();
        state.pending = Default::default();
        let cancelled = state.active.as_mut().map(ActivePreview::cancel);
        if let Some(new) = cancelled {
            state.count_cancellation(new);
        }
    }

    pub(super) fn stats(&self) -> PreviewQueueStats {
        let state = self.lock();
        PreviewQueueStats {
            pending: state.has_pending(),
            active: state.active.is_some(),
            ..state.stats
        }
    }

    fn lock(&self) -> MutexGuard<'_, PreviewMailboxState> {
        self.state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }
}

pub fn should_replace_preview(current: PreviewTicket, candidate: PreviewTicket) -> bool {
    current.document_id == candidate.document_id
        && (candidate.revision > current.revision
            || (candidate.revision == current.revision && candidate.sequence >= current.sequence))
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use rohditor_core::PreviewOptions;
    use rohditor_edit::EditRecipe;
    use rohditor_raw::RawFrame;

    use super::*;
    use crate::coordinator::{Development, PreviewBackend, PreviewResolution, fake_frame};

    fn job(frame: &Arc<RawFrame>, ticket: PreviewTicket) -> PreviewJob {
        PreviewJob {
            ticket,
            photo_id: ticket.document_id,
            development: Development::Edit,
            frame: Arc::clone(frame),
            recipe: EditRecipe::default(),
            options: PreviewOptions::default(),
            plugins: rohditor_core::PluginSet::default(),
            backend: PreviewBackend::Cpu,
            resolution: PreviewResolution::Fit,
        }
    }

    fn comparison(document_id: u64, revision: u64) -> PreviewTicket {
        PreviewTicket {
            lane: PreviewLane::Comparison,
            ..PreviewTicket::edited(document_id, revision, revision)
        }
    }

    struct Fixture {
        frame: Arc<RawFrame>,
        mailbox: PreviewMailbox,
        sender: mpsc::Sender<WorkerRequest>,
        receiver: mpsc::Receiver<WorkerRequest>,
    }

    impl Fixture {
        fn new() -> Self {
            let (sender, receiver) = mpsc::channel();
            Self {
                frame: Arc::new(fake_frame()),
                mailbox: PreviewMailbox::default(),
                sender,
                receiver,
            }
        }

        fn queue(&self, ticket: PreviewTicket) {
            self.mailbox
                .queue(job(&self.frame, ticket), &self.sender)
                .expect("the worker is listening");
        }
    }

    #[test]
    fn lanes_queue_side_by_side_and_the_edit_runs_first() {
        let fixture = Fixture::new();
        fixture.queue(comparison(4, 1));
        // A newer edit revision supersedes nothing of the other lane.
        fixture.queue(PreviewTicket::edited(4, 9, 9));
        assert!(matches!(
            fixture.receiver.try_recv(),
            Ok(WorkerRequest::PreviewAvailable)
        ));
        assert!(fixture.receiver.try_recv().is_err(), "one wake for both");

        let (first, more) = fixture.mailbox.take().expect("the edit");
        assert_eq!(first.job.ticket.lane, PreviewLane::Edited);
        assert!(more, "the comparison still waits");
        fixture
            .mailbox
            .finish(first.job.ticket, PreviewCompletion::Completed);
        let (second, more) = fixture.mailbox.take().expect("the comparison");
        assert_eq!(second.job.ticket, comparison(4, 1));
        assert!(!more);
        assert_eq!(fixture.mailbox.stats().coalesced, 0);
    }

    #[test]
    fn a_comparison_never_cancels_the_running_edit() {
        let fixture = Fixture::new();
        fixture.queue(PreviewTicket::edited(4, 1, 1));
        let (edit, _) = fixture.mailbox.take().expect("the edit runs");
        fixture.queue(comparison(4, 1));
        fixture.queue(comparison(4, 2));
        assert!(!edit.cancellation.is_cancelled());
        assert_eq!(fixture.mailbox.stats().cancellation_requests, 0);
    }

    #[test]
    fn cancelling_the_comparison_leaves_the_edit_intact() {
        let fixture = Fixture::new();
        fixture.queue(PreviewTicket::edited(4, 1, 1));
        let (edit, _) = fixture.mailbox.take().expect("the edit runs");
        fixture.queue(PreviewTicket::edited(4, 2, 2));
        fixture.queue(comparison(4, 1));

        fixture.mailbox.abandon(4, Some(PreviewLane::Comparison));

        // The running edit was only cancelled by the newer edit, not by the abandon.
        assert_eq!(fixture.mailbox.stats().cancellation_requests, 1);
        assert!(edit.cancellation.is_cancelled());
        let (next, more) = fixture.mailbox.take().expect("the newer edit stays queued");
        assert_eq!(next.job.ticket, PreviewTicket::edited(4, 2, 2));
        assert!(!more, "the comparison is gone");
    }

    #[test]
    fn cancelling_the_edit_leaves_the_comparison_intact() {
        let fixture = Fixture::new();
        fixture.queue(comparison(4, 1));
        let (running, _) = fixture.mailbox.take().expect("the comparison runs");
        fixture.queue(PreviewTicket::edited(4, 1, 1));
        // The edit preempts the running comparison; take it back to look at the edit only.
        fixture
            .mailbox
            .finish(running.job.ticket, PreviewCompletion::Completed);
        let (edit, more) = fixture.mailbox.take().expect("the edit runs");
        assert!(!more);
        fixture.queue(comparison(4, 2));

        fixture.mailbox.abandon(4, Some(PreviewLane::Edited));

        assert!(edit.cancellation.is_cancelled());
        let (next, _) = fixture.mailbox.take().expect("the comparison stays queued");
        assert_eq!(next.job.ticket, comparison(4, 2));
        assert!(!next.cancellation.is_cancelled());
    }

    #[test]
    fn another_documents_preview_drops_every_lane_of_the_previous_one() {
        let fixture = Fixture::new();
        fixture.queue(comparison(4, 1));
        let (running, _) = fixture.mailbox.take().expect("the comparison runs");
        fixture.queue(comparison(4, 2));
        assert!(
            running.cancellation.is_cancelled(),
            "superseded in its lane"
        );

        fixture.queue(PreviewTicket::edited(5, 1, 1));
        let (next, more) = fixture.mailbox.take().expect("the other document");
        assert_eq!(next.job.ticket.document_id, 5);
        assert!(!more, "the old comparison was dropped");
    }

    #[test]
    fn an_edit_preempts_a_running_comparison_which_runs_again_after_it() {
        let fixture = Fixture::new();
        fixture.queue(comparison(4, 1));
        let (running, _) = fixture.mailbox.take().expect("the comparison runs");
        assert!(fixture.receiver.try_recv().is_ok());

        fixture.queue(PreviewTicket::edited(4, 1, 1));
        assert!(running.cancellation.is_cancelled(), "the edit goes first");
        assert!(fixture.receiver.try_recv().is_ok(), "the edit is woken for");

        // The worker abandons the comparison and queues it again.
        let wake = fixture
            .mailbox
            .finish(running.job.ticket, PreviewCompletion::Cancelled);
        assert!(!wake, "the edit's wake is still waiting");
        let (edit, more) = fixture.mailbox.take().expect("the edit runs first");
        assert_eq!(edit.job.ticket.lane, PreviewLane::Edited);
        assert!(more, "the comparison waits for another turn");
        fixture
            .mailbox
            .finish(edit.job.ticket, PreviewCompletion::Completed);
        let (again, more) = fixture.mailbox.take().expect("the comparison runs again");
        assert_eq!(again.job.ticket, comparison(4, 1));
        assert!(!more);
    }

    #[test]
    fn a_preempted_comparison_asks_for_a_wake_when_no_edit_is_left_to_run() {
        let fixture = Fixture::new();
        fixture.queue(comparison(4, 1));
        let (running, _) = fixture.mailbox.take().expect("the comparison runs");
        fixture.queue(PreviewTicket::edited(4, 1, 1));
        // The edit was rendered elsewhere (a resident GPU source) and dropped.
        fixture.mailbox.abandon(4, Some(PreviewLane::Edited));
        // Consume the wake of the dropped edit, as the worker does.
        assert!(fixture.mailbox.take().is_none());

        let wake = fixture
            .mailbox
            .finish(running.job.ticket, PreviewCompletion::Cancelled);
        assert!(wake, "nothing else would wake the worker");
        assert!(fixture.mailbox.take().is_some());
    }

    #[test]
    fn a_newer_comparison_replaces_a_preempted_one() {
        let fixture = Fixture::new();
        fixture.queue(comparison(4, 1));
        let (running, _) = fixture.mailbox.take().expect("the comparison runs");
        fixture.queue(PreviewTicket::edited(4, 1, 1));
        fixture.queue(comparison(4, 2));

        assert!(
            !fixture
                .mailbox
                .finish(running.job.ticket, PreviewCompletion::Cancelled)
        );
        let (edit, more) = fixture.mailbox.take().expect("the edit");
        assert!(more);
        fixture
            .mailbox
            .finish(edit.job.ticket, PreviewCompletion::Completed);
        let (next, more) = fixture.mailbox.take().expect("the newer comparison");
        assert_eq!(next.job.ticket, comparison(4, 2), "not the preempted one");
        assert!(!more, "the old one did not come back");
    }

    #[test]
    fn stopping_the_comparison_does_not_bring_back_a_preempted_one() {
        let fixture = Fixture::new();
        fixture.queue(comparison(4, 1));
        let (running, _) = fixture.mailbox.take().expect("the comparison runs");
        fixture.queue(PreviewTicket::edited(4, 1, 1));
        fixture.mailbox.abandon(4, Some(PreviewLane::Comparison));

        fixture
            .mailbox
            .finish(running.job.ticket, PreviewCompletion::Cancelled);
        let (edit, more) = fixture.mailbox.take().expect("the edit");
        assert!(!more, "the comparison stays gone");
        assert_eq!(edit.job.ticket.lane, PreviewLane::Edited);
    }

    #[test]
    fn a_comparison_of_the_edits_document_only_yields_to_that_document() {
        let fixture = Fixture::new();
        fixture.queue(comparison(4, 1));
        let (running, _) = fixture.mailbox.take().expect("the comparison runs");
        // Another document's edit cancels it for good, not as a preemption.
        fixture.queue(PreviewTicket::edited(5, 1, 1));
        assert!(running.cancellation.is_cancelled());
        assert!(
            !fixture
                .mailbox
                .finish(running.job.ticket, PreviewCompletion::Cancelled)
        );
        let (next, more) = fixture.mailbox.take().expect("the other document's edit");
        assert_eq!(next.job.ticket.document_id, 5);
        assert!(!more);
    }
}
