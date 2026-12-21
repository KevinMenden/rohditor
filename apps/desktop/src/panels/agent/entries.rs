//! The thread itself: the user's messages, the agent's replies and reasoning, its tool calls,
//! and notes on how the turn ended.

use gpui::{
    AnyElement, Context, Entity, Focusable, IntoElement, MouseButton, ObjectFit, SharedString, div,
    img, prelude::*,
};
use rohditor_agent::{
    AgentChunk, AgentMessage, AgentState, AgentThread, ConnectionStatus, Content, StopReason,
    ThreadEntry, ThreadError, ThreadStatus, ToolCall,
};

use super::{AgentPanel, closed_message, markdown};
use crate::assets::Icon;
use crate::theme::{RADIUS, SMALL_FONT_SIZE, theme};
use crate::ui::button::{button, icon};
use crate::ui::menu::MenuEntry;
use crate::ui::selectable::{self, TextSelection, selectable_text};
use crate::ui::test_id::TestId as _;
use crate::ui::text_input;

/// The key of a foldable part of a thread (reasoning, a tool call) in
/// [`AgentPanel::unfolded`].
pub(super) fn fold_key(thread: &AgentThread, part: &str) -> String {
    format!("{:?}/{part}", thread.id)
}

/// The text of the thread's first user message (or first link name), for a title.
pub(super) fn first_user_text(thread: &AgentThread) -> Option<String> {
    thread.entries.iter().find_map(|entry| match entry {
        ThreadEntry::User(message) => message
            .content
            .iter()
            .find_map(|content| match content {
                Content::Text(text) if !text.trim().is_empty() => Some(text.trim().to_owned()),
                _ => None,
            })
            .or_else(|| {
                message.content.iter().find_map(|content| match content {
                    Content::Link { name, .. } => Some(name.clone()),
                    _ => None,
                })
            }),
        _ => None,
    })
}

impl AgentPanel {
    pub(super) fn thread_view(&mut self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        self.selection.update(cx, |state, _| state.begin_frame());
        let state = self
            .connection()
            .map(|connection| connection.read(Clone::clone))
            .unwrap_or_default();
        let agent = self
            .running
            .as_ref()
            .map_or_else(String::new, |running| running.agent.name.clone());
        let thread = self.active.and_then(|id| state.thread(id)).cloned();
        let mut children: Vec<AnyElement> = Vec::new();
        if let Some(thread) = &thread {
            let count = thread.entries.len();
            let mut calls: Vec<&ToolCall> = Vec::new();
            for (index, entry) in thread.entries.iter().enumerate() {
                let last = index + 1 == count;
                // Tool calls in a row gather into one card.
                if let ThreadEntry::ToolCall(call) = entry {
                    calls.push(call);
                    if last {
                        children.push(self.tool_calls(thread, &calls, true, cx));
                    }
                    continue;
                }
                if !calls.is_empty() {
                    children.push(self.tool_calls(thread, &calls, false, cx));
                    calls.clear();
                }
                children.push(self.entry(thread, index, entry, last, cx));
            }
            children.extend(self.thread_status(&agent, &state, thread, cx));
        } else {
            children.extend(self.connection_status(&agent, &state, cx));
        }
        if children.is_empty() {
            children.push(empty_thread(&agent).into_any_element());
        }
        let selection = self.selection.clone();
        let right_selection = self.selection.clone();
        let overlays = self.overlays.clone();
        let focus = self.selection.focus_handle(cx);
        div()
            .id("agent-thread")
            .key_context(selectable::CONTEXT)
            .track_focus(&focus)
            .flex()
            .flex_col()
            .flex_1()
            .min_h_0()
            .gap_3()
            .p_3()
            .overflow_y_scroll()
            .track_scroll(&self.scroll)
            .on_action(cx.listener(|this, _: &text_input::Copy, _, cx| {
                this.selection.update(cx, TextSelection::copy);
            }))
            .on_action(cx.listener(|this, _: &text_input::SelectAll, _, cx| {
                this.selection.update(cx, TextSelection::select_all);
            }))
            .on_mouse_down(MouseButton::Left, move |event, window, cx| {
                selection.update(cx, |state, cx| state.mouse_down(event, window, cx));
            })
            .on_mouse_down(MouseButton::Right, move |event, window, cx| {
                cx.stop_propagation();
                let mut entries = Vec::new();
                if right_selection.read(cx).has_selection() {
                    let copy_selection = right_selection.clone();
                    entries.push(MenuEntry::new("Copy", move |_, cx| {
                        copy_selection.update(cx, TextSelection::copy);
                    }));
                }
                let select_selection = right_selection.clone();
                let select_focus = right_selection.focus_handle(cx);
                entries.push(MenuEntry::new("Select All", move |window, cx| {
                    window.focus(&select_focus, cx);
                    select_selection.update(cx, TextSelection::select_all);
                }));
                overlays.update(cx, |overlays, cx| {
                    overlays.show_menu(event.position, entries, window, cx);
                });
            })
            .on_mouse_move(cx.listener(|this, event, _, cx| {
                this.selection
                    .update(cx, |state, cx| state.mouse_move(event, cx));
            }))
            .on_mouse_up(
                MouseButton::Left,
                cx.listener(|this, event, _, cx| {
                    this.selection
                        .update(cx, |state, cx| state.mouse_up(event, cx));
                }),
            )
            .on_mouse_up_out(
                MouseButton::Left,
                cx.listener(|this, event, _, cx| {
                    this.selection
                        .update(cx, |state, cx| state.mouse_up(event, cx));
                }),
            )
            .on_scroll(cx.listener(|this, event, window, cx| {
                this.scrolled(event, window, cx);
            }))
            .children(children)
    }

    fn entry(
        &mut self,
        thread: &AgentThread,
        index: usize,
        entry: &ThreadEntry,
        last: bool,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let theme = theme();
        let id = format!("entry-{index}");
        match entry {
            ThreadEntry::User(message) => div()
                .test_id(format!("agent-user:{index}"))
                .flex_none()
                .px_2()
                .py_1p5()
                .rounded(RADIUS)
                .border_1()
                .border_color(theme.border)
                .bg(theme.element)
                .child(self.contents(&id, &message.content))
                .into_any_element(),
            ThreadEntry::Agent(message) => {
                let thinking = last
                    && thread.status == ThreadStatus::Generating
                    && matches!(message.chunks.last(), Some(AgentChunk::Thought(_)));
                self.agent_message(thread, index, message, thinking, cx)
            }
            ThreadEntry::ToolCall(_) => unreachable!("tool calls are drawn in runs"),
        }
    }

    /// Messages, images and links in the order they came.
    fn contents(&mut self, id: &str, contents: &[Content]) -> AnyElement {
        let mut children: Vec<AnyElement> = Vec::new();
        let mut text = String::new();
        let mut links: Vec<AnyElement> = Vec::new();
        let selection = self.selection.clone();
        let flush_text = |text: &mut String, children: &mut Vec<AnyElement>| {
            if !text.is_empty() {
                let id = format!("{id}.{}", children.len());
                children.push(markdown::render(&id, &markdown::parse(text), &selection));
                text.clear();
            }
        };
        let flush_links = |links: &mut Vec<AnyElement>, children: &mut Vec<AnyElement>| {
            if !links.is_empty() {
                children.push(
                    div()
                        .flex()
                        .flex_wrap()
                        .gap_1()
                        .children(std::mem::take(links))
                        .into_any_element(),
                );
            }
        };
        for content in contents {
            match content {
                Content::Text(chunk) => {
                    flush_links(&mut links, &mut children);
                    text.push_str(chunk);
                }
                Content::Link { name, .. } => {
                    flush_text(&mut text, &mut children);
                    links.push(super::mentions::message_mention_chip(name).into_any_element());
                }
                Content::Image(image) => {
                    flush_text(&mut text, &mut children);
                    flush_links(&mut links, &mut children);
                    children.push(self.image_element(image));
                }
            }
        }
        flush_text(&mut text, &mut children);
        flush_links(&mut links, &mut children);
        div()
            .flex()
            .flex_col()
            .gap_2()
            .children(children)
            .into_any_element()
    }

    /// The image at the width of the thread. Its box gets the image's own shape, which GPUI
    /// does not give an image of a relative width.
    pub(super) fn image_element(&mut self, image: &rohditor_agent::Image) -> AnyElement {
        let theme = theme();
        let (image, aspect) = self.image(image);
        div()
            .flex_none()
            .w_full()
            .when_some(aspect, |frame, aspect| frame.aspect_ratio(aspect))
            .rounded(RADIUS)
            .border_1()
            .border_color(theme.border)
            .overflow_hidden()
            .child(img(image).size_full().object_fit(ObjectFit::Contain))
            .into_any_element()
    }

    /// The agent's reply, with each run of reasoning folded under a "Thinking" line.
    fn agent_message(
        &mut self,
        thread: &AgentThread,
        index: usize,
        message: &AgentMessage,
        thinking: bool,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let mut parts: Vec<AnyElement> = Vec::new();
        let mut run: Vec<Content> = Vec::new();
        let mut run_is_thought = false;
        let groups = message.chunks.len();
        for (position, chunk) in message.chunks.iter().enumerate() {
            let (content, thought) = match chunk {
                AgentChunk::Message(content) => (content, false),
                AgentChunk::Thought(content) => (content, true),
            };
            if !run.is_empty() && thought != run_is_thought {
                let part = format!("{index}.{position}");
                parts.push(self.message_part(thread, &part, &run, run_is_thought, false, cx));
                run.clear();
            }
            run_is_thought = thought;
            run.push(content.clone());
            if position + 1 == groups {
                let part = format!("{index}.{position}");
                parts.push(self.message_part(thread, &part, &run, thought, thinking, cx));
            }
        }
        div()
            .test_id(format!("agent-message:{index}"))
            .flex()
            .flex_col()
            .flex_none()
            .gap_2()
            .children(parts)
            .into_any_element()
    }

    fn message_part(
        &mut self,
        thread: &AgentThread,
        part: &str,
        contents: &[Content],
        thought: bool,
        thinking: bool,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        if !thought {
            return self.contents(part, contents);
        }
        let theme = theme();
        let key = fold_key(thread, part);
        let unfolded = self.unfolded.contains(&key);
        let label = if thinking { "Thinking…" } else { "Thought" };
        let toggle = key.clone();
        div()
            .flex()
            .flex_col()
            .flex_none()
            .gap_1()
            .child(
                div()
                    .id(SharedString::from(format!("thought:{part}")))
                    .test_id(format!("agent-thought:{part}"))
                    .flex()
                    .items_center()
                    .gap_1p5()
                    .text_color(theme.muted)
                    .cursor_pointer()
                    .hover(move |style| style.text_color(theme.text))
                    .child(icon(Icon::Thought, theme.muted))
                    .child(label)
                    .child(icon(
                        if unfolded {
                            Icon::ChevronDown
                        } else {
                            Icon::ChevronRight
                        },
                        theme.faint,
                    ))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.toggle_fold(toggle.clone(), cx);
                    })),
            )
            .when(unfolded, |part_view| {
                part_view.child(
                    div()
                        .ml_2()
                        .pl_2()
                        .border_l_1()
                        .border_color(theme.border)
                        .text_color(theme.muted)
                        .child(self.contents(&key, contents)),
                )
            })
            .into_any_element()
    }

    /// While the agent starts, or after its connection ended, before any thread.
    fn connection_status(
        &self,
        agent: &str,
        state: &AgentState,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        match &state.status {
            ConnectionStatus::Starting | ConnectionStatus::Ready => {
                Some(busy(format!("Starting {agent}…")).into_any_element())
            }
            status => {
                let message = closed_message(agent, status).unwrap_or_default();
                Some(self.restart_callout(message, cx).into_any_element())
            }
        }
    }

    /// What follows the entries: that the agent is starting or working, why the thread
    /// cannot go on, or why the turn ended early.
    fn thread_status(
        &self,
        agent: &str,
        state: &AgentState,
        thread: &AgentThread,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let theme = theme();
        match thread.status {
            ThreadStatus::Starting => {
                return Some(busy(format!("Starting {agent}…")).into_any_element());
            }
            ThreadStatus::Loading => return Some(busy("Loading the thread…").into_any_element()),
            ThreadStatus::Generating => {
                let text = if thread.pending_permissions().next().is_some() {
                    "Waiting for your answer…"
                } else {
                    "Working…"
                };
                return Some(busy(text).into_any_element());
            }
            ThreadStatus::Idle | ThreadStatus::Unavailable => {}
        }
        if let Some(error) = &thread.error {
            return Some(match error {
                ThreadError::AuthRequired => {
                    self.sign_in_callout(agent, state, cx).into_any_element()
                }
                ThreadError::Disconnected => {
                    let message = closed_message(agent, &state.status)
                        .unwrap_or_else(|| format!("{agent} stopped."));
                    self.restart_callout(message, cx).into_any_element()
                }
                ThreadError::Agent(message) => callout(
                    format!("{agent}: {message}"),
                    &self.selection,
                    "thread-error",
                )
                .into_any_element(),
            });
        }
        let note = match thread.stop_reason? {
            StopReason::EndTurn => return None,
            StopReason::Cancelled => "Stopped.",
            StopReason::MaxTokens => "The agent reached its output limit.",
            StopReason::MaxTurnRequests => "The agent reached its limit of steps for one message.",
            StopReason::Refusal => "The agent refused to go on.",
        };
        Some(
            div()
                .text_size(SMALL_FONT_SIZE)
                .text_color(theme.muted)
                .child(note)
                .into_any_element(),
        )
    }

    fn restart_callout(&self, message: String, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        callout(message, &self.selection, "restart-error").child(div().flex().child(button(
            "restart-agent",
            "Restart",
            cx.listener(|this, _, _, cx| this.restart(cx)),
        )))
    }

    /// The agent needs the user to sign in: its own ways, or else a hint to sign in where the
    /// agent runs.
    fn sign_in_callout(
        &self,
        agent: &str,
        state: &AgentState,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let theme = theme();
        let methods = state.auth_methods.iter().map(|method| {
            let id = method.id.clone();
            div()
                .id(SharedString::from(format!("sign-in:{}", method.id)))
                .test_id(format!("button:sign-in:{}", method.id))
                .px_3()
                .py_1()
                .rounded(RADIUS)
                .border_1()
                .border_color(theme.border)
                .bg(theme.element)
                .cursor_pointer()
                .hover(move |style| style.bg(theme.hover))
                .child(method.name.clone())
                .on_click(cx.listener(move |this, _, _, cx| this.sign_in(&id, cx)))
        });
        let text = if state.auth_methods.is_empty() {
            format!(
                "{agent} needs you to sign in. Sign in where it is installed, then start a new thread."
            )
        } else {
            format!("{agent} needs you to sign in.")
        };
        let failed = match &state.auth {
            rohditor_agent::AuthStatus::Failed(message) => Some(message.clone()),
            _ => None,
        };
        callout(text, &self.selection, "sign-in-error")
            .child(div().flex().flex_wrap().gap_2().children(methods))
            .children(failed.map(|message| {
                div()
                    .text_size(SMALL_FONT_SIZE)
                    .text_color(theme.error)
                    .child(message)
            }))
    }
}

/// A line with the loader, while something runs.
fn busy(text: impl Into<SharedString>) -> impl IntoElement {
    let theme = theme();
    div()
        .test_id("agent-busy")
        .flex()
        .items_center()
        .gap_1p5()
        .text_size(SMALL_FONT_SIZE)
        .text_color(theme.muted)
        .child(super::tool_call::loader("busy-loader"))
        .child(text.into())
}

/// A bordered note about a problem, with room for buttons below its text.
fn callout(
    text: impl Into<SharedString>,
    selection: &Entity<TextSelection>,
    id: &'static str,
) -> gpui::Div {
    let theme = theme();
    div()
        .flex()
        .flex_col()
        .flex_none()
        .gap_2()
        .p_2()
        .rounded(RADIUS)
        .border_1()
        .border_color(theme.error)
        .child(
            div()
                .flex()
                .gap_1p5()
                .child(icon(Icon::Warning, theme.error))
                .child(div().flex_1().min_w_0().child(selectable_text(
                    selection.clone(),
                    id,
                    text.into(),
                ))),
        )
}

/// What a new thread shows before the first message.
fn empty_thread(agent: &str) -> impl IntoElement {
    let theme = theme();
    div()
        .flex()
        .flex_col()
        .gap_1()
        .pt_6()
        .items_center()
        .text_color(theme.muted)
        .child(icon(Icon::Agent, theme.faint))
        .child(format!("Ask {agent} about the open photo, or to edit it."))
        .child(
            div()
                .text_size(SMALL_FONT_SIZE)
                .text_color(theme.faint)
                .child("For example: make this warmer and lift the shadows"),
        )
}
