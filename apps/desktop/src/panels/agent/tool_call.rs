//! The tool calls in the thread. A run of calls in a row shares one card, a row per call: what
//! the agent runs, its status, the images it returned (the previews it rendered), its arguments
//! and output when unfolded, and the buttons that answer its permission request. Once the run is
//! over, a card of more than one call folds to a summary line, with the previews kept in view.

use std::time::Duration;

use gpui::{
    Animation, AnimationExt as _, AnyElement, Context, Entity, IntoElement, SharedString,
    Transformation, div, percentage, prelude::*, px, svg,
};
use rohditor_agent::{
    AgentThread, Content, PermissionAnswer, PermissionKind, PermissionOption, PermissionRequest,
    ThreadStatus, ToolCall, ToolCallStatus, ToolKind,
};

use super::AgentPanel;
use super::entries::fold_key;
use crate::assets::Icon;
use crate::theme::{RADIUS, SMALL_FONT_SIZE, mono_font_family, theme};
use crate::ui::button::icon;
use crate::ui::selectable::{TextSelection, selectable_text};
use crate::ui::test_id::TestId as _;

/// How much of a long argument or output an unfolded call shows.
const MAX_DETAIL_CHARS: usize = 4000;

impl AgentPanel {
    /// A run of tool calls in a row as one card. `tail` says whether the run ends the thread,
    /// so more calls may still join it.
    pub(super) fn tool_calls(
        &mut self,
        thread: &AgentThread,
        calls: &[&ToolCall],
        tail: bool,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let theme = theme();
        let generating = thread.status == ThreadStatus::Generating;
        let waiting = calls.iter().any(|call| waits_for_answer(call));
        let over = !waiting
            && !(tail && generating)
            && (!generating || calls.iter().all(|call| is_finished(call.status)));
        let mut card = div()
            .flex()
            .flex_col()
            .flex_none()
            .rounded(RADIUS)
            .border_1()
            .border_color(if waiting { theme.warning } else { theme.border })
            .overflow_hidden();
        // A single call is its own summary.
        let summarised = over && calls.len() > 1;
        if summarised {
            let key = fold_key(thread, &format!("tools:{}", calls[0].id));
            let unfolded = self.unfolded.contains(&key);
            card = card.child(self.summary(calls, key, unfolded, cx));
            if !unfolded {
                // Folded, the run still shows the previews it rendered.
                let images = self.images_of(calls.iter().copied());
                return card
                    .when(!images.is_empty(), |card| card.child(image_strip(images)))
                    .into_any_element();
            }
        }
        for (index, call) in calls.iter().enumerate() {
            let row = self.tool_call(thread, call, generating, cx);
            card = card.child(
                div()
                    .when(index > 0 || summarised, |row| {
                        row.border_t_1().border_color(theme.border)
                    })
                    .child(row),
            );
        }
        card.into_any_element()
    }

    /// The line a finished run folds to: how many calls it made and how they ended.
    fn summary(
        &self,
        calls: &[&ToolCall],
        key: String,
        unfolded: bool,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let theme = theme();
        let failed = calls
            .iter()
            .filter(|call| call.status == ToolCallStatus::Failed)
            .count();
        let outcome = calls
            .iter()
            .map(|call| call.status)
            .max_by_key(|status| match status {
                ToolCallStatus::Completed => 0,
                ToolCallStatus::Pending | ToolCallStatus::InProgress => 1,
                ToolCallStatus::Canceled => 2,
                ToolCallStatus::Failed => 3,
            })
            .unwrap_or(ToolCallStatus::Completed);
        let first = calls.first().map_or("", |call| call.id.as_str());
        div()
            .id(SharedString::from(format!("tools:{first}")))
            .test_id(format!("agent-tools:{first}"))
            .flex()
            .items_center()
            .gap_1p5()
            .px_2()
            .py_1()
            .cursor_pointer()
            .hover(move |style| style.bg(theme.hover))
            .child(icon(Icon::Tool, theme.muted))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .child(format!("{} tool calls", calls.len())),
            )
            .when(failed > 0, |line| {
                line.child(
                    div()
                        .text_size(SMALL_FONT_SIZE)
                        .text_color(theme.error)
                        .child(format!("{failed} failed")),
                )
            })
            .child(status(first, outcome, false, false))
            .child(icon(
                if unfolded {
                    Icon::ChevronDown
                } else {
                    Icon::ChevronRight
                },
                theme.faint,
            ))
            .on_click(cx.listener(move |this, _, _, cx| this.toggle_fold(key.clone(), cx)))
    }

    /// The images the calls returned, in order.
    fn images_of<'a>(&mut self, calls: impl Iterator<Item = &'a ToolCall>) -> Vec<AnyElement> {
        calls
            .flat_map(|call| &call.content)
            .filter_map(|content| match content {
                Content::Image(image) => Some(self.image_element(image)),
                _ => None,
            })
            .collect()
    }

    /// One call's row of its card.
    fn tool_call(
        &mut self,
        thread: &AgentThread,
        call: &ToolCall,
        generating: bool,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let theme = theme();
        let key = fold_key(thread, &format!("tool:{}", call.id));
        let unfolded = self.unfolded.contains(&key);
        let images = self.images_of(std::iter::once(call));
        let toggle = key.clone();
        let header = div()
            .id(SharedString::from(format!("tool:{}", call.id)))
            .test_id(format!("agent-tool:{}", call.id))
            .flex()
            .items_center()
            .gap_1p5()
            .px_2()
            .py_1()
            .cursor_pointer()
            .hover(move |style| style.bg(theme.hover))
            .child(icon(kind_icon(call.kind), theme.muted))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .child(tool_title(&call.title)),
            )
            .child(status(
                &call.id,
                call.status,
                waits_for_answer(call),
                generating,
            ))
            .child(icon(
                if unfolded {
                    Icon::ChevronDown
                } else {
                    Icon::ChevronRight
                },
                theme.faint,
            ))
            .on_click(cx.listener(move |this, _, _, cx| this.toggle_fold(toggle.clone(), cx)));
        let selection = self.selection.clone();
        div()
            .flex()
            .flex_col()
            .child(header)
            .when(unfolded, |row| row.child(details(call, &selection)))
            .when(!images.is_empty(), |row| row.child(image_strip(images)))
            .children(
                call.permission
                    .as_ref()
                    .map(|permission| self.permission(permission, cx)),
            )
            .into_any_element()
    }

    /// The buttons of an open request, or which option the user picked.
    fn permission(&self, permission: &PermissionRequest, cx: &mut Context<Self>) -> AnyElement {
        let theme = theme();
        let row = div()
            .flex()
            .flex_wrap()
            .items_center()
            .gap_1()
            .px_2()
            .py_1()
            .border_t_1()
            .border_color(theme.border)
            .text_size(SMALL_FONT_SIZE);
        match &permission.answer {
            None => {
                let id = permission.id;
                row.child(
                    div()
                        .flex_1()
                        .text_color(theme.warning)
                        .child("Allow this?"),
                )
                .children(permission.options.iter().map(|option| {
                    let chosen = option.id.clone();
                    option_button(option).on_click(cx.listener(move |this, _, _, cx| {
                        this.answer(id, &chosen, cx);
                    }))
                }))
                .into_any_element()
            }
            Some(answer) => {
                let text = match answer {
                    PermissionAnswer::Selected(id) => permission
                        .options
                        .iter()
                        .find(|option| &option.id == id)
                        .map_or_else(|| id.clone(), |option| option.name.clone()),
                    PermissionAnswer::Cancelled => "Not answered".to_owned(),
                };
                let text = match answer {
                    PermissionAnswer::Selected(_) => format!("You chose: {text}"),
                    PermissionAnswer::Cancelled => text,
                };
                row.text_color(theme.faint).child(text).into_any_element()
            }
        }
    }
}

/// Whether the call waits for the user to answer its permission request.
fn waits_for_answer(call: &ToolCall) -> bool {
    call.permission
        .as_ref()
        .is_some_and(|permission| permission.answer.is_none())
}

const fn is_finished(status: ToolCallStatus) -> bool {
    matches!(
        status,
        ToolCallStatus::Completed | ToolCallStatus::Failed | ToolCallStatus::Canceled
    )
}

fn image_strip(images: Vec<AnyElement>) -> impl IntoElement {
    div().flex().flex_col().gap_1().p_1().children(images)
}

fn option_button(option: &PermissionOption) -> gpui::Stateful<gpui::Div> {
    let theme = theme();
    let allows = matches!(
        option.kind,
        PermissionKind::AllowOnce | PermissionKind::AllowAlways
    );
    div()
        .id(SharedString::from(format!("permission:{}", option.id)))
        .test_id(format!("button:permission:{}", option.id))
        .px_2()
        .py_0p5()
        .rounded(RADIUS)
        .border_1()
        .border_color(if allows { theme.accent } else { theme.border })
        .bg(theme.element)
        .cursor_pointer()
        .hover(move |style| style.bg(theme.hover))
        .child(option.name.clone())
}

/// The call's arguments and its output (`content`, or `raw_output` when no content was sent).
fn details(call: &ToolCall, selection: &Entity<TextSelection>) -> impl IntoElement {
    let theme = theme();
    let input = call
        .raw_input
        .as_ref()
        .and_then(|input| serde_json::to_string_pretty(input).ok());
    let outputs: Vec<String> = call
        .content
        .iter()
        .filter_map(|content| match content {
            Content::Text(text) => Some(text.clone()),
            Content::Link { name, .. } => Some(name.clone()),
            Content::Image(_) => None,
        })
        .collect();
    let output = if outputs.is_empty() {
        call.raw_output
            .as_ref()
            .and_then(|output| serde_json::to_string_pretty(output).ok())
    } else {
        Some(outputs.join("\n"))
    };
    let section = |label: &'static str, text: String, id_suffix: &'static str| {
        div()
            .flex()
            .flex_col()
            .gap_0p5()
            .child(div().text_color(theme.faint).child(label))
            .child(
                div()
                    .px_1p5()
                    .py_1()
                    .rounded(RADIUS)
                    .bg(theme.editor)
                    .font_family(mono_font_family())
                    .child(selectable_text(
                        selection.clone(),
                        format!("tool:{}:{id_suffix}", call.id),
                        shorten(text),
                    )),
            )
    };
    div()
        .flex()
        .flex_col()
        .gap_2()
        .px_2()
        .py_1p5()
        .border_t_1()
        .border_color(theme.border)
        .text_size(SMALL_FONT_SIZE)
        .children(input.map(|input| section("Input", input, "input")))
        .children(output.map(|output| section("Output", output, "output")))
}

fn shorten(mut text: String) -> String {
    if text.len() > MAX_DETAIL_CHARS {
        let mut end = MAX_DETAIL_CHARS;
        while !text.is_char_boundary(end) {
            end -= 1;
        }
        text.truncate(end);
        text.push('…');
    }
    text
}

fn status(id: &str, status: ToolCallStatus, waiting: bool, generating: bool) -> AnyElement {
    let theme = theme();
    if waiting {
        return icon(Icon::Warning, theme.warning).into_any_element();
    }
    match status {
        ToolCallStatus::Pending | ToolCallStatus::InProgress if generating => {
            loader(SharedString::from(format!("tool-loader:{id}"))).into_any_element()
        }
        ToolCallStatus::Pending | ToolCallStatus::InProgress => div()
            .text_size(SMALL_FONT_SIZE)
            .text_color(theme.faint)
            .child("Incomplete")
            .into_any_element(),
        ToolCallStatus::Completed => icon(Icon::Check, theme.success).into_any_element(),
        ToolCallStatus::Failed => icon(Icon::Close, theme.error).into_any_element(),
        ToolCallStatus::Canceled => div()
            .text_size(SMALL_FONT_SIZE)
            .text_color(theme.faint)
            .child("Stopped")
            .into_any_element(),
    }
}

/// A turning loader, for what is still running.
pub(super) fn loader(id: impl Into<gpui::ElementId>) -> impl IntoElement {
    svg()
        .path(Icon::Loader.path())
        .size(px(14.0))
        .flex_none()
        .text_color(theme().accent)
        .with_animation(
            id,
            Animation::new(Duration::from_millis(1200)).repeat(),
            |loader, delta| loader.with_transformation(Transformation::rotate(percentage(delta))),
        )
}

fn kind_icon(kind: ToolKind) -> Icon {
    match kind {
        ToolKind::Read | ToolKind::Fetch => Icon::Image,
        ToolKind::Edit => Icon::Sliders,
        ToolKind::Search => Icon::Search,
        ToolKind::Think => Icon::Thought,
        ToolKind::Delete | ToolKind::Move | ToolKind::Execute | ToolKind::Other => Icon::Tool,
    }
}

/// A tool's name as people read it: `mcp__rohditor__set_parameters` becomes "Set parameters".
/// Titles the agent wrote as a sentence stay as they are.
pub(super) fn tool_title(title: &str) -> String {
    let name = title
        .strip_prefix("mcp__")
        .and_then(|rest| rest.rsplit("__").next())
        .unwrap_or(title);
    if name.contains(char::is_whitespace) || !name.contains('_') {
        return name.to_owned();
    }
    let words = name.replace('_', " ");
    let mut chars = words.chars();
    chars.next().map_or_else(String::new, |first| {
        first.to_uppercase().chain(chars).collect()
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tool_names_read_as_words() {
        assert_eq!(
            tool_title("mcp__rohditor__set_parameters"),
            "Set parameters"
        );
        assert_eq!(tool_title("render_preview"), "Render preview");
        assert_eq!(
            tool_title("Read the edits of A.ARW"),
            "Read the edits of A.ARW"
        );
        assert_eq!(tool_title("Export"), "Export");
    }

    #[test]
    fn long_details_are_cut_on_a_character() {
        let text = "é".repeat(MAX_DETAIL_CHARS);
        let short = shorten(text);
        assert!(short.ends_with('…'));
        assert!(short.len() <= MAX_DETAIL_CHARS + '…'.len_utf8());
    }
}
