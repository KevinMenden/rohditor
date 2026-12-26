//! The plugin command that is running, in the status bar.

use gpui::{Context, IntoElement, div, prelude::*};

use super::Workspace;
use crate::assets::Icon;
use crate::theme::theme;
use crate::ui::button::icon_button;
use crate::ui::test_id::TestId as _;

impl Workspace {
    /// The name and the cancel button of the running command, if there is one.
    pub(super) fn plugin_command_status(
        &self,
        cx: &Context<Self>,
    ) -> Option<impl IntoElement + use<>> {
        let label = self.session.read(cx).document()?.running_command()?;
        let text = format!("Running “{label}”…");
        let session = self.session.clone();
        Some(
            div()
                .test_id("plugin-command-status")
                .flex()
                .flex_none()
                .items_center()
                .gap_1()
                .child(div().text_color(theme().muted).child(text))
                .child(icon_button(
                    "cancel-plugin-command",
                    Icon::Close,
                    "Cancel the plugin command",
                    true,
                    move |_, _, cx| {
                        session.update(cx, |session, cx| session.cancel_plugin_command(cx));
                    },
                )),
        )
    }
}
