//! The agent dock: the agent panel, right of the left dock. It is shown and hidden on its own,
//! so the files or albums stay in view beside the agent's thread.

use gpui::{Context, IntoElement, StyleRefinement, Window, div, prelude::*};

use super::Workspace;
use crate::panels::agent::AgentPanel;
use crate::theme::{AGENT_WIDTH, theme};

impl Workspace {
    /// Show the agent panel, which starts the agent the first time.
    pub(super) fn show_agent(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.agent_open = true;
        self.agent_panel
            .update(cx, |panel, cx| panel.opened(window, cx));
        cx.notify();
    }

    pub(super) fn toggle_agent(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.agent_open {
            self.agent_open = false;
            self.focus.focus(window, cx);
            cx.notify();
        } else {
            self.show_agent(window, cx);
        }
    }

    pub(super) fn new_agent_thread(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.show_agent(window, cx);
        self.agent_panel.update(cx, AgentPanel::new_thread);
    }

    pub(super) fn agent_dock(&self) -> impl IntoElement + use<> {
        let theme = theme();
        div()
            .flex()
            .flex_col()
            .flex_none()
            // The agent's thread needs room for its text and previews.
            .w(AGENT_WIDTH)
            .h_full()
            .bg(theme.panel)
            .border_r_1()
            .border_color(theme.border)
            .child(
                self.agent_panel
                    .clone()
                    .cached(StyleRefinement::default().flex_1().min_h_0().w_full()),
            )
    }
}
