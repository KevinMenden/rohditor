//! Bounded newest-wins preview scheduling, independent of RAW decoding and
//! export execution. Keeping this state machine isolated makes cancellation
//! and coalescing behavior testable without growing the worker implementation.
//!
//! Every preview lane (see [`PreviewLane`]) keeps at most one pending job, and
//! a newer job only replaces or cancels work of its own lane, so a comparison
//! render never cancels the edit's preview or the other way round. The worker
//! runs one job at a time and takes the edited lane first.

use std::sync::{Mutex, MutexGuard, mpsc};

use rohditor_core::CancellationToken;

use super::{PreviewJob, PreviewQueueStats, WorkerRequest};
use crate::document::{PreviewLane, PreviewTicket};

#[derive(Debug)]
struct ActivePreview {
    ticket: PreviewTicket,
    cancellation: CancellationToken,
}

impl ActivePreview {
    /// Cancel the job; returns whether that is a new cancellation request.
    fn cancel(&self) -> bool {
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

        // Work for another document is no longer wanted at all; work for this
        // document only when the new job supersedes it in the same lane.
        let superseded = |ticket: PreviewTicket| {
            ticket.document_id != job.ticket.document_id
                || (ticket.lane == lane && should_replace_preview(ticket, job.ticket))
        };
        if let Some(active) = &state.active
            && superseded(active.ticket)
        {
            let new = active.cancel();
            state.count_cancellation(new);
        }
        for other in PreviewLane::ALL.into_iter().filter(|other| *other != lane) {
            if state.pending[other.index()]
                .as_ref()
                .is_some_and(|pending| pending.ticket.document_id != job.ticket.document_id)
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
        });
        Some((ScheduledPreview { job, cancellation }, more))
    }

    pub(super) fn finish(&self, ticket: PreviewTicket, completion: PreviewCompletion) {
        let mut state = self.lock();
        if state
            .active
            .as_ref()
            .is_some_and(|active| active.ticket == ticket)
        {
            state.active = None;
        }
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
        if let Some(active) = &state.active
            && matches(active.ticket)
        {
            let new = active.cancel();
            state.count_cancellation(new);
        }
    }

    pub(super) fn cancel_all(&self) {
        let mut state = self.lock();
        state.pending = Default::default();
        if let Some(active) = &state.active {
            let new = active.cancel();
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
