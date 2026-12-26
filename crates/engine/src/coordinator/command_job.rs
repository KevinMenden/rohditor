//! The worker job that runs a plugin command on the open photo.
//!
//! What the command looks at comes from the cached preview base, so it is made here. The command
//! itself runs on a thread of its own: it may take as long as its time limit, and previews must not
//! wait for it.

use std::sync::Arc;
use std::thread;

use rohditor_core::{CancellationToken, CpuPipeline, PreviewOptions};
use rohditor_edit::EditRecipe;
use rohditor_raw::RawFrame;

use super::WorkerEvent;
use super::range_jobs::with_base;
use crate::document::PreviewTicket;
use crate::plugins::{PluginCommand, command_photo};
use crate::preview_cache::PreviewCache;
use crate::wake::EventSink;

/// Run one command on one photo. The answer is a [`WorkerEvent::CommandFinished`], or nothing once
/// `cancellation` fired.
#[derive(Debug)]
pub struct CommandJob {
    pub ticket: PreviewTicket,
    /// Tells the runs of one document apart.
    pub run: u64,
    pub command: PluginCommand,
    pub frame: Arc<RawFrame>,
    pub recipe: EditRecipe,
    /// The photo's own default recipe.
    pub defaults: EditRecipe,
    pub options: PreviewOptions,
    pub cancellation: CancellationToken,
}

pub(super) fn process_command(
    job: CommandJob,
    sink: &EventSink<WorkerEvent>,
    pipeline: &CpuPipeline,
    preview_cache: &mut PreviewCache,
) {
    if job.cancellation.is_cancelled() {
        return;
    }
    let (document_id, run) = (job.ticket.document_id, job.run);
    let finished = move |result| WorkerEvent::CommandFinished {
        document_id,
        run,
        result,
    };
    let photo = with_base(
        job.ticket,
        &job.frame,
        &job.recipe,
        job.options,
        &job.cancellation,
        pipeline,
        preview_cache,
        |base| {
            command_photo(
                base,
                &job.frame.info,
                &job.recipe,
                &job.defaults,
                &job.cancellation,
            )
            .map_err(|error| error.to_string())
        },
    );
    let photo = match photo {
        Ok(photo) => photo,
        Err(message) => {
            if !job.cancellation.is_cancelled() {
                sink.send(finished(Err(message)));
            }
            return;
        }
    };
    let (command, cancellation) = (job.command, job.cancellation);
    let thread_sink = sink.clone();
    let started = thread::Builder::new()
        .name("rohditor-plugin-command".to_owned())
        .spawn(move || {
            let result = command.run(&photo, &cancellation);
            if !cancellation.is_cancelled() {
                thread_sink.send(finished(result.map_err(|error| error.to_string())));
            }
        });
    if let Err(error) = started {
        sink.send(finished(Err(format!("no thread to run it on: {error}"))));
    }
}

#[cfg(test)]
mod tests {
    // Tests unwrap freely; a failure panics with a useful backtrace anyway.
    #![allow(clippy::unwrap_used)]

    use std::sync::mpsc;
    use std::time::Duration;

    use super::*;
    use crate::coordinator::fake_frame;
    use crate::coordinator::test_support::fixture_command;

    fn job(command: &str) -> CommandJob {
        CommandJob {
            ticket: PreviewTicket::edited(3, 1, 1),
            run: 9,
            command: fixture_command(command),
            frame: Arc::new(fake_frame()),
            recipe: EditRecipe::default(),
            defaults: EditRecipe::default(),
            options: PreviewOptions::default(),
            cancellation: CancellationToken::default(),
        }
    }

    /// Start `job`; the channel closes when its thread is gone.
    fn start(job: CommandJob) -> mpsc::Receiver<WorkerEvent> {
        let (sender, receiver) = mpsc::channel();
        process_command(
            job,
            &EventSink::new(sender, crate::wake::noop()),
            &CpuPipeline::default(),
            &mut PreviewCache::default(),
        );
        receiver
    }

    #[test]
    fn the_changes_or_the_reason_come_back_with_the_run() {
        for (command, expected) in [
            ("brighten", Ok(2)),
            (
                "refuse",
                Err("the plugin declined this photo: deliberate refusal".to_owned()),
            ),
        ] {
            let events: Vec<_> = start(job(command)).iter().collect();
            let [
                WorkerEvent::CommandFinished {
                    document_id: 3,
                    run: 9,
                    result,
                },
            ] = &events[..]
            else {
                panic!("one answer, not {events:?}");
            };
            assert_eq!(result.clone().map(|changes| changes.len()), expected);
        }
    }

    #[test]
    fn a_cancelled_command_stops_without_an_answer() {
        let running = job("spin");
        let cancellation = running.cancellation.clone();
        let command = running.command.clone();
        let events = start(running);
        cancellation.cancel();
        // Long before the time limit of the command.
        let answer = events.recv_timeout(Duration::from_secs(10));
        assert_eq!(
            answer.unwrap_err(),
            mpsc::RecvTimeoutError::Disconnected,
            "the thread ends without an answer"
        );
        assert!(!command.is_faulted());

        let queued = job("brighten");
        queued.cancellation.cancel();
        assert!(start(queued).iter().next().is_none());
    }
}
