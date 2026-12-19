//! The agent dock: the agent panel, right of the left dock. It is shown and hidden on its own,
//! so the files or albums stay in view beside the agent's thread.

use gpui::{
    Context, IntoElement, MouseButton, MouseDownEvent, MouseMoveEvent, Pixels, StyleRefinement,
    Window, div, prelude::*, px,
};

use super::Workspace;
use super::views::MainView;
use crate::panels::agent::AgentPanel;
use crate::theme::{DEVELOP_WIDTH, FILES_WIDTH, theme};
use crate::ui::resize_handle::{ResizeSide, resize_handle};
use crate::ui::test_id::TestId as _;

/// Minimum width kept free for the viewport or gallery while dragging the agent dock.
const MIN_CENTER_WIDTH: Pixels = px(280.0);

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
            self.agent_width.end_drag();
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

    pub(super) fn drag_agent_width(
        &mut self,
        event: &MouseMoveEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.agent_width.is_dragging() {
            return;
        }
        let mut occupied = MIN_CENTER_WIDTH;
        if self.files_open {
            occupied += FILES_WIDTH;
        }
        if self.develop_open && self.view != MainView::Gallery {
            occupied += DEVELOP_WIDTH;
        }
        let available = window.viewport_size().width - occupied;
        if self
            .agent_width
            .drag_to(event.position.x, ResizeSide::Right, available)
        {
            cx.notify();
        }
    }

    pub(super) fn end_agent_resize(&mut self, cx: &mut Context<Self>) {
        if self.agent_width.end_drag() {
            cx.notify();
        }
    }

    pub(super) fn agent_dock(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let theme = theme();
        let dragging = self.agent_width.is_dragging();
        let handle = resize_handle(ResizeSide::Right, dragging)
            .test_id("agent-resize-handle")
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, event: &MouseDownEvent, window, cx| {
                    window.prevent_default();
                    if event.click_count == 2 {
                        this.agent_width.reset();
                    } else {
                        this.agent_width.begin_drag(event.position.x);
                    }
                    cx.stop_propagation();
                    cx.notify();
                }),
            );
        div()
            .test_id("agent-dock")
            .relative()
            .flex()
            .flex_col()
            .flex_none()
            // The agent's thread needs room for its text and previews.
            .w(self.agent_width.width())
            .h_full()
            .bg(theme.panel)
            .border_r_1()
            .border_color(theme.border)
            .child(
                self.agent_panel
                    .clone()
                    .cached(StyleRefinement::default().flex_1().min_h_0().w_full()),
            )
            .child(handle)
    }
}
