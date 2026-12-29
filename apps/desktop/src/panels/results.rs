//! The dialog that lists what became of each photo or file of an action on many of them.

use gpui::{
    App, Context, DismissEvent, EventEmitter, FocusHandle, Focusable, IntoElement, Render, Role,
    SharedString, Window, div, prelude::*, px, relative,
};
use rohditor_sidecar::PhotoId;

use crate::theme::{SMALL_FONT_SIZE, theme};
use crate::ui::button::button;
use crate::ui::keys::{Cancel, Confirm};
use crate::ui::test_id::TestId as _;

/// One photo or file and what became of it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResultRow {
    name: String,
    result: String,
    failed: bool,
}

impl ResultRow {
    /// `result` is what became of `name`, or why it `failed`.
    pub fn new(name: impl Into<String>, result: impl Into<String>, failed: bool) -> Self {
        Self {
            name: name.into(),
            result: result.into(),
            failed,
        }
    }

    pub fn done(photo: &PhotoId, result: impl Into<String>) -> Self {
        Self::new(photo_name(photo), result, false)
    }

    pub fn failed(photo: &PhotoId, reason: &str) -> Self {
        Self::new(photo_name(photo), format!("Failed: {reason}"), true)
    }
}

/// The photo's file name, with the copy label for **Virtual copies**.
fn photo_name(photo: &PhotoId) -> String {
    let path = photo.path();
    let base = path.file_name().unwrap_or(path.as_os_str());
    let base = base.to_string_lossy();
    match photo.copy_label() {
        Some(label) => format!("{base} ({label})"),
        None => base.into_owned(),
    }
}

pub struct ResultsDialog {
    focus: FocusHandle,
    /// What the test and the element are found by.
    id: &'static str,
    label: &'static str,
    headline: String,
    rows: Vec<ResultRow>,
}

impl EventEmitter<DismissEvent> for ResultsDialog {}

impl Focusable for ResultsDialog {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

impl ResultsDialog {
    /// `headline` sums the `rows` up in one line; `label` is what screen readers say.
    pub fn new(
        id: &'static str,
        label: &'static str,
        headline: String,
        rows: Vec<ResultRow>,
        cx: &mut Context<Self>,
    ) -> Self {
        Self {
            focus: cx.focus_handle(),
            id,
            label,
            headline,
            rows,
        }
    }
}

impl Render for ResultsDialog {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = theme();
        let rows = self.rows.iter().map(|row| {
            let color = if row.failed { theme.error } else { theme.muted };
            div()
                .flex()
                .justify_between()
                .gap_3()
                .child(
                    div()
                        .flex_none()
                        .max_w(relative(0.5))
                        .child(SharedString::from(row.name.clone())),
                )
                .child(
                    // What does not fit goes on in the next line.
                    div()
                        .min_w_0()
                        .text_right()
                        .text_color(color)
                        .child(SharedString::from(row.result.clone())),
                )
        });
        div()
            .id(self.id)
            .role(Role::Dialog)
            .aria_label(self.label)
            .test_id(self.id)
            .track_focus(&self.focus)
            .on_action(cx.listener(|_, _: &Confirm, _, cx| cx.emit(DismissEvent)))
            .on_action(cx.listener(|_, _: &Cancel, _, cx| cx.emit(DismissEvent)))
            .w(px(440.0))
            .flex()
            .flex_col()
            .gap_3()
            .p_4()
            .rounded(px(8.0))
            .border_1()
            .border_color(theme.border)
            .bg(theme.elevated)
            .shadow_lg()
            .child(self.headline.clone())
            .child(
                div()
                    .id("results")
                    .flex()
                    .flex_col()
                    .gap_1()
                    .max_h(px(260.0))
                    .overflow_y_scroll()
                    .text_size(SMALL_FONT_SIZE)
                    .children(rows.collect::<Vec<_>>()),
            )
            .child(div().flex().justify_end().child(button(
                "close",
                "Close",
                cx.listener(|_, _, _, cx| cx.emit(DismissEvent)),
            )))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_failure_is_explained_with_its_reason() {
        let failed = ResultRow::failed(&PhotoId::original("/photos/C.ARW"), "no sidecar");
        assert_eq!(failed.name, "C.ARW");
        assert_eq!(failed.result, "Failed: no sidecar");
        assert!(failed.failed);
    }
}
