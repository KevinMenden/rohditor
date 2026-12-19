//! The list of threads: this run's threads, to switch to, and the agent's earlier sessions,
//! to resume when the agent can.

use std::path::PathBuf;

use gpui::{AnyElement, Context, IntoElement, SharedString, div, prelude::*};
use rohditor_agent::{AgentThread, ThreadId, ThreadStatus};

use super::{AgentPanel, View, entries};
use crate::theme::{RADIUS, SMALL_FONT_SIZE, theme};
use crate::ui::selectable::TextSelection;
use crate::ui::test_id::TestId as _;

impl AgentPanel {
    pub(super) fn threads_view(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let theme = theme();
        let state = self
            .connection()
            .map(|connection| connection.read(Clone::clone))
            .unwrap_or_default();
        let open: Vec<AnyElement> = state
            .threads
            .iter()
            .rev()
            .map(|thread| self.thread_row(thread, cx))
            .collect();
        // Sessions that are not open here already.
        let earlier: Vec<AnyElement> = state
            .sessions
            .iter()
            .filter(|session| {
                !state
                    .threads
                    .iter()
                    .any(|thread| thread.session_id.as_deref() == Some(&session.session_id))
            })
            .map(|session| {
                let title = session
                    .title
                    .clone()
                    .unwrap_or_else(|| session.session_id.clone());
                let detail = session.updated_at.clone().unwrap_or_default();
                let resumable = state.features.load_session;
                let (id, cwd) = (session.session_id.clone(), session.cwd.clone());
                row(
                    format!("session:{}", session.session_id),
                    title,
                    detail,
                    false,
                )
                .when(resumable, |row| {
                    row.on_click(cx.listener(move |this, _, _, cx| {
                        this.resume(id.clone(), cwd.clone(), cx);
                    }))
                })
                .into_any_element()
            })
            .collect();
        let heading = |text: &'static str| {
            div()
                .px_1()
                .pt_2()
                .text_size(SMALL_FONT_SIZE)
                .text_color(theme.faint)
                .child(text)
        };
        div()
            .id("agent-threads-list")
            .flex()
            .flex_col()
            .flex_1()
            .min_h_0()
            .gap_0p5()
            .p_2()
            .overflow_y_scroll()
            .child(heading("This session"))
            .children(open)
            .when(!earlier.is_empty(), |list| {
                list.child(heading("Earlier")).children(earlier)
            })
    }

    fn thread_row(&self, thread: &AgentThread, cx: &mut Context<Self>) -> AnyElement {
        let title = thread
            .title
            .clone()
            .or_else(|| entries::first_user_text(thread))
            .unwrap_or_else(|| "New thread".to_owned());
        let detail = match thread.status {
            ThreadStatus::Generating => "Working…",
            ThreadStatus::Unavailable => "Ended",
            ThreadStatus::Starting | ThreadStatus::Loading => "Starting…",
            ThreadStatus::Idle => "",
        };
        let id = thread.id;
        row(
            format!("thread:{:?}", thread.id),
            title,
            detail.to_owned(),
            self.active == Some(id),
        )
        .on_click(cx.listener(move |this, _, _, cx| this.switch_to(id, cx)))
        .into_any_element()
    }

    fn switch_to(&mut self, thread: ThreadId, cx: &mut Context<Self>) {
        self.active = Some(thread);
        self.view = View::Thread;
        self.follow = true;
        self.selection.update(cx, TextSelection::clear);
        self.scroll.scroll_to_bottom();
        cx.notify();
    }

    fn resume(&mut self, session_id: String, cwd: PathBuf, cx: &mut Context<Self>) {
        let Some(connection) = self.connection() else {
            return;
        };
        if let Ok(thread) = connection.load_thread(session_id, cwd) {
            self.switch_to(thread, cx);
        }
    }
}

fn row(id: String, title: String, detail: String, selected: bool) -> gpui::Stateful<gpui::Div> {
    let theme = theme();
    div()
        .id(SharedString::from(id.clone()))
        .test_id(format!("agent-{id}"))
        .flex()
        .items_center()
        .gap_2()
        .px_2()
        .py_1()
        .rounded(RADIUS)
        .cursor_pointer()
        .when(selected, |row| row.bg(theme.selected))
        .when(!selected, |row| {
            row.hover(move |style| style.bg(theme.hover))
        })
        .child(div().flex_1().min_w_0().truncate().child(title))
        .child(
            div()
                .flex_none()
                .text_size(SMALL_FONT_SIZE)
                .text_color(theme.faint)
                .child(detail),
        )
}
