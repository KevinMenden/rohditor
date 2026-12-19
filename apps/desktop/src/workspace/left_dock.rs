//! The left dock: the file tree, the albums, the agent panel and, when asked for, the
//! diagnostics, as tabs.

use gpui::{
    Action, Context, IntoElement, MouseButton, Role, StyleRefinement, Window, div, prelude::*,
};

use super::Workspace;
use crate::actions::{
    Command, NewAgentThread, NewAlbum, OpenFolder, ShowAlbums, ShowFiles, ToggleAgentPanel,
    ToggleDiagnostics,
};
use crate::assets::Icon;
use crate::panels::agent::AgentPanel;
use crate::theme::{AGENT_WIDTH, FILES_WIDTH, RADIUS, TAB_HEIGHT, theme};
use crate::ui::button::{command_button, icon};
use crate::ui::test_id::TestId as _;
use crate::ui::tooltip::tooltip;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum LeftTab {
    Files,
    Albums,
    Agent,
    Diagnostics,
}

impl Workspace {
    pub(super) fn show_left(&mut self, tab: LeftTab, cx: &mut Context<Self>) {
        self.files_open = true;
        self.left_tab = tab;
        cx.notify();
    }

    /// Whether the agent panel is in view.
    pub(super) fn agent_shown(&self) -> bool {
        self.files_open && self.left_tab == LeftTab::Agent
    }

    /// Show the agent panel, which starts the agent the first time.
    pub(super) fn show_agent(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.show_left(LeftTab::Agent, cx);
        self.agent_panel
            .update(cx, |panel, cx| panel.opened(window, cx));
    }

    /// Hide the dock while the agent panel is in view; otherwise show the panel.
    pub(super) fn toggle_agent(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.agent_shown() {
            self.files_open = false;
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

    /// Add the diagnostics tab and show it.
    pub fn show_diagnostics(&mut self, cx: &mut Context<Self>) {
        self.diagnostics_open = true;
        self.show_left(LeftTab::Diagnostics, cx);
    }

    /// Remove the diagnostics tab while it is in view; otherwise add it and show it.
    pub(super) fn toggle_diagnostics(&mut self, cx: &mut Context<Self>) {
        let in_view = self.files_open && self.left_tab == LeftTab::Diagnostics;
        self.diagnostics_open = !in_view;
        self.show_left(
            if in_view {
                LeftTab::Files
            } else {
                LeftTab::Diagnostics
            },
            cx,
        );
    }

    pub(super) fn left_dock(&self) -> impl IntoElement + use<> {
        let theme = theme();
        let current = self.left_tab;
        let style = StyleRefinement::default().flex_1().min_h_0().w_full();
        let panel = match current {
            LeftTab::Files => self.files.clone().cached(style).into_any_element(),
            LeftTab::Albums => self.albums.clone().cached(style).into_any_element(),
            LeftTab::Agent => self.agent_panel.clone().cached(style).into_any_element(),
            LeftTab::Diagnostics => self.diagnostics.clone().cached(style).into_any_element(),
        };
        let add = match current {
            LeftTab::Files => Some(command_button("add-folder", Icon::Plus, OpenFolder, true)),
            LeftTab::Albums => Some(command_button("add-album", Icon::Plus, NewAlbum, true)),
            LeftTab::Agent => Some(command_button(
                "new-agent-thread",
                Icon::Plus,
                NewAgentThread,
                true,
            )),
            LeftTab::Diagnostics => None,
        };
        // The agent's thread needs room for its text and previews.
        let width = if current == LeftTab::Agent {
            AGENT_WIDTH
        } else {
            FILES_WIDTH
        };
        div()
            .flex()
            .flex_col()
            .flex_none()
            .w(width)
            .h_full()
            .bg(theme.panel)
            .border_r_1()
            .border_color(theme.border)
            .child(
                div()
                    .id("left-tabs")
                    .role(Role::TabList)
                    .flex()
                    .flex_none()
                    .items_center()
                    .gap_1()
                    .h(TAB_HEIGHT)
                    .px_1()
                    .border_b_1()
                    .border_color(theme.border)
                    .child(tab(
                        "Files",
                        Icon::Files,
                        current == LeftTab::Files,
                        true,
                        &ShowFiles,
                    ))
                    .child(tab(
                        "Albums",
                        Icon::Album,
                        current == LeftTab::Albums,
                        true,
                        &ShowAlbums,
                    ))
                    // Named only while shown: the files dock is too narrow for three names.
                    .child(tab(
                        "Agent",
                        Icon::Agent,
                        current == LeftTab::Agent,
                        current == LeftTab::Agent,
                        &ToggleAgentPanel,
                    ))
                    .when(self.diagnostics_open, |tabs| {
                        let selected = current == LeftTab::Diagnostics;
                        tabs.child(diagnostics_tab(selected))
                    })
                    .child(div().flex_1())
                    .children(add),
            )
            .child(panel)
    }
}

/// The diagnostics tab is an icon only, for room. Pressing it while it is shown removes it.
fn diagnostics_tab(selected: bool) -> impl IntoElement + use<> {
    command_button("tab-diagnostics", Icon::Activity, ToggleDiagnostics, true)
        .role(Role::Tab)
        .aria_selected(selected)
        .when(selected, |tab| tab.bg(theme().selected))
}

fn tab(
    label: &'static str,
    glyph: Icon,
    selected: bool,
    named: bool,
    action: &dyn Action,
) -> impl IntoElement + use<> {
    let theme = theme();
    let action = action.boxed_clone();
    div()
        .id(label)
        .role(Role::Tab)
        .aria_label(label)
        .aria_selected(selected)
        .test_id(format!("tab:{label}"))
        .tab_index(0)
        .relative()
        .flex()
        .items_center()
        .gap_1()
        .px_2()
        .py_0p5()
        .rounded(RADIUS)
        .border_1()
        .border_color(gpui::transparent_black())
        .focus_visible(move |style| style.border_color(theme.accent))
        .cursor_pointer()
        .text_color(if selected { theme.text } else { theme.muted })
        .when(selected, |tab| tab.bg(theme.selected))
        .when(!selected, |tab| {
            tab.hover(move |style| style.bg(theme.hover))
        })
        .on_mouse_down(MouseButton::Left, |_, window, _| window.prevent_default())
        .when(!named, |tab| {
            let key = Command::of(action.as_ref()).key_label().map(Into::into);
            tab.tooltip(tooltip(label, key))
        })
        .child(icon(glyph, if selected { theme.text } else { theme.muted }))
        .when(named, |tab| tab.child(label))
        .on_click(move |_, window, cx| window.dispatch_action(action.boxed_clone(), cx))
}
