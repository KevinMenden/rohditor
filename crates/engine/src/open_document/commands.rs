//! Running a plugin command on the open photo: from the request to one undo step.
//!
//! The worker runs the command (`coordinator/command_job.rs`) and its answer waits here until no
//! slider is being dragged, since a change would split the drag's undo step. The answer names
//! settings, not a whole recipe, so edits made while the command ran are kept.

use std::sync::Arc;

use rohditor_core::{CancellationToken, PreviewOptions};
use rohditor_plugin::SettingChange;

use super::OpenDocument;
use crate::coordinator::{CommandJob, RenderCoordinator};
use crate::plugins::{PluginCommand, apply_changes};

/// What a command answered: the settings to change, or why it could not.
pub type CommandAnswer = Result<Vec<SettingChange>, String>;

/// The command of this document that is running or waits to be applied, if any.
#[derive(Default)]
pub(super) struct CommandState {
    runs: u64,
    current: Option<CurrentCommand>,
}

struct CurrentCommand {
    run: u64,
    label: String,
    cancellation: CancellationToken,
    answer: Option<CommandAnswer>,
}

/// Whatever ends a command early (another one, a cancel, closing the photo) stops the plugin.
impl Drop for CurrentCommand {
    fn drop(&mut self) {
        self.cancellation.cancel();
    }
}

impl OpenDocument {
    /// The label of the command that is running.
    #[must_use]
    pub fn running_command(&self) -> Option<&str> {
        Some(self.command.current.as_ref()?.label.as_str())
    }

    /// Run `command` on the photo as it is edited now, instead of one that is still running.
    /// [`Self::sync_command`] applies its answer.
    pub fn run_command(
        &mut self,
        coordinator: &RenderCoordinator,
        command: PluginCommand,
        options: PreviewOptions,
    ) -> Result<(), String> {
        self.cancel_command();
        let Some(frame) = &self.frame else {
            return Err("the photo is still opening".to_owned());
        };
        self.command.runs += 1;
        let cancellation = CancellationToken::default();
        let current = CurrentCommand {
            run: self.command.runs,
            label: command.contribution.label.clone(),
            cancellation: cancellation.clone(),
            answer: None,
        };
        coordinator.run_command(CommandJob {
            ticket: self.ticket(),
            run: current.run,
            command,
            frame: Arc::clone(frame),
            recipe: self.edits.recipe().clone(),
            defaults: self.default_recipe(),
            options,
            cancellation,
        })?;
        self.command.current = Some(current);
        Ok(())
    }

    /// Stop the running command. Nothing changes.
    pub fn cancel_command(&mut self) {
        self.command.current = None;
    }

    /// The worker's answer to `run`. One this document no longer waits for is ignored.
    pub(super) fn command_finished(&mut self, run: u64, answer: CommandAnswer) {
        if let Some(current) = &mut self.command.current
            && current.run == run
        {
            current.answer = Some(answer);
        }
    }

    /// Apply a finished command as one undo step, once no slider is being dragged. Returns `None`
    /// while there is none, else whether the recipe changed or why the command failed. Cheap
    /// enough to run every frame.
    pub fn sync_command(&mut self) -> Option<Result<bool, String>> {
        if self.edits.gesture_active() {
            return None;
        }
        let current = self
            .command
            .current
            .take_if(|current| current.answer.is_some())?;
        let label = &current.label;
        let next = (current.answer.as_ref()?.as_ref())
            .map_err(Clone::clone)
            .and_then(|changes| {
                apply_changes(self.edits.recipe(), &self.default_recipe(), changes)
            });
        let next = match next {
            Ok(next) => next,
            Err(reason) => return Some(Err(format!("“{label}” did not run: {reason}"))),
        };
        let changed = self.edits.set_discrete_labelled(next, label.clone());
        if !changed {
            self.notice = Some(format!("“{label}” changes nothing here"));
        }
        Some(Ok(changed))
    }
}

#[cfg(test)]
mod tests {
    // Tests unwrap freely; a failure panics with a useful backtrace anyway.
    #![allow(clippy::unwrap_used)]

    use std::path::PathBuf;
    use std::time::{Duration, Instant};

    use rohditor_core::default_recipe;

    use super::*;
    use crate::coordinator::test_support::fixture_command;
    use crate::coordinator::{WorkerEvent, fake_frame};

    fn document() -> OpenDocument {
        let mut document =
            OpenDocument::opening(1, PathBuf::from("a.arw"), default_recipe(None), None);
        document.frame = Some(Arc::new(fake_frame()));
        document
    }

    fn coordinator() -> RenderCoordinator {
        RenderCoordinator::new(crate::wake::noop()).expect("worker starts")
    }

    /// Hand the document the worker's answers until its command has one.
    fn wait_for_answer(coordinator: &RenderCoordinator, document: &mut OpenDocument) {
        let deadline = Instant::now() + Duration::from_secs(20);
        let answered = |document: &OpenDocument| {
            let current = document.command.current.as_ref();
            current.is_some_and(|current| current.answer.is_some())
        };
        while !answered(document) {
            assert!(Instant::now() < deadline, "the command never finished");
            for event in coordinator.try_events() {
                if let WorkerEvent::CommandFinished { run, result, .. } = event {
                    document.command_finished(run, result);
                }
            }
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    fn run(coordinator: &RenderCoordinator, document: &mut OpenDocument, id: &str) {
        let command = fixture_command(id);
        document
            .run_command(coordinator, command, PreviewOptions::default())
            .unwrap();
    }

    #[test]
    fn a_command_is_one_undo_step_and_keeps_edits_made_meanwhile() {
        let coordinator = coordinator();
        let mut document = document();
        run(&coordinator, &mut document, "brighten");
        assert_eq!(document.running_command(), Some("Brighten"));
        assert_eq!(document.sync_command(), None, "not finished yet");

        // A slider is dragged while it runs; the answer waits for the end of the drag.
        let mut dragged = document.edits.recipe().clone();
        dragged.light.shadows = 0.3;
        assert!(document.edits.set_during_gesture(dragged.clone()));
        wait_for_answer(&coordinator, &mut document);
        assert_eq!(document.sync_command(), None);
        document.edits.finish_gesture();
        assert_eq!(document.sync_command(), Some(Ok(true)));
        assert_eq!(document.running_command(), None);

        let recipe = document.edits.recipe();
        assert_eq!((recipe.light.exposure_ev, recipe.light.shadows), (1.0, 0.3));
        assert_eq!(document.edits.undo_label(), Some("Brighten"));
        assert!(document.edits.undo());
        assert_eq!(document.edits.recipe(), &dragged);
        assert!(document.edits.redo());
        assert_eq!(document.edits.recipe().light.exposure_ev, 1.0);
    }

    #[test]
    fn a_failure_or_an_empty_answer_changes_nothing_and_is_reported() {
        let coordinator = coordinator();
        let mut document = document();
        for (id, reason) in [
            ("refuse", "deliberate refusal"),
            ("unknown-setting", "light.sparkle"),
            ("trap", "crashed"),
        ] {
            run(&coordinator, &mut document, id);
            wait_for_answer(&coordinator, &mut document);
            let Some(Err(message)) = document.sync_command() else {
                panic!("{id} fails");
            };
            assert!(message.contains(reason), "{message}");
        }
        run(&coordinator, &mut document, "nothing");
        wait_for_answer(&coordinator, &mut document);
        assert_eq!(document.sync_command(), Some(Ok(false)));
        assert!(document.notice.is_some());
        assert!(!document.edits.can_undo());
    }

    #[test]
    fn a_newer_command_a_cancel_and_a_closed_photo_stop_the_running_one() {
        let coordinator = coordinator();
        let mut document = document();
        let token = |document: &OpenDocument| {
            let current = document.command.current.as_ref().expect("a command runs");
            (current.run, current.cancellation.clone())
        };
        run(&coordinator, &mut document, "spin");
        let (first_run, first) = token(&document);
        run(&coordinator, &mut document, "spin");
        let (_, second) = token(&document);
        assert!(first.is_cancelled() && !second.is_cancelled());
        // An answer to the first that was already on its way is ignored.
        document.command_finished(first_run, Ok(Vec::new()));
        assert_eq!(document.sync_command(), None);
        assert!(document.running_command().is_some());

        document.cancel_command();
        assert!(second.is_cancelled());
        assert_eq!(document.running_command(), None);

        run(&coordinator, &mut document, "spin");
        let (_, third) = token(&document);
        drop(document);
        assert!(third.is_cancelled());
    }
}
