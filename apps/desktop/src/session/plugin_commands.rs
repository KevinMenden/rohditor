//! Running plugin commands on the open photo.

use gpui::{Context, EventEmitter};
use rohditor_engine::open_document::CommandAnswer;
use rohditor_engine::plugins::PluginCommand;

use super::Session;

/// A plugin command failed, with what to tell the user.
pub struct PluginCommandFailed(pub String);

impl EventEmitter<PluginCommandFailed> for Session {}

impl Session {
    /// The plugin commands that can run now: none without a photo.
    pub fn plugin_commands(&self) -> Vec<PluginCommand> {
        let ready = (self.document.as_ref()).is_some_and(|document| document.frame.is_some());
        if ready {
            self.plugins().commands()
        } else {
            Vec::new()
        }
    }

    pub fn run_plugin_command(&mut self, command: PluginCommand, cx: &mut Context<Self>) {
        let options = self.renderer.preview_options();
        let Some(document) = self.document.as_mut() else {
            return;
        };
        if let Err(error) = document.run_command(&self.renderer.coordinator, command, options) {
            cx.emit(PluginCommandFailed(error));
        }
        cx.notify();
    }

    /// Stop the running plugin command. The photo stays as it is.
    pub fn cancel_plugin_command(&mut self, cx: &mut Context<Self>) {
        if let Some(document) = self.document.as_mut() {
            document.cancel_command();
        }
        cx.notify();
    }

    pub(super) fn plugin_command_finished(
        &mut self,
        document_id: u64,
        run: u64,
        answer: CommandAnswer,
    ) {
        let failed = answer.is_err();
        if let Some(document) = self.current(document_id) {
            document.command_finished(run, answer);
        }
        if failed {
            // A plugin that crashed is off, and with it its adjustments.
            self.refresh_plugin_snapshot();
            self.queue_preview();
        }
    }

    /// Apply what a finished command answered, unless a slider is being dragged.
    pub(super) fn sync_plugin_command(&mut self, cx: &mut Context<Self>) {
        let document = self.document.as_mut();
        match document.and_then(|document| document.sync_command()) {
            Some(Ok(true)) => self.queue_preview(),
            Some(Err(message)) => cx.emit(PluginCommandFailed(message)),
            Some(Ok(false)) | None => {}
        }
    }
}
