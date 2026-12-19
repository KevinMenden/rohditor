//! The agent's plan, above the message box: folded to the step in progress and a count, and
//! unfolded to every step with its status.

use gpui::{Context, IntoElement, div, prelude::*};
use rohditor_agent::{PlanEntry, PlanStatus};

use super::AgentPanel;
use crate::assets::Icon;
use crate::theme::{RADIUS, SMALL_FONT_SIZE, theme};
use crate::ui::button::icon;
use crate::ui::test_id::TestId as _;

impl AgentPanel {
    pub(super) fn plan(&self, cx: &mut Context<Self>) -> Option<impl IntoElement + use<>> {
        let theme = theme();
        let plan = self
            .connection()?
            .read(|state| Some(state.thread(self.active?)?.plan.clone()))?;
        if plan.is_empty() {
            return None;
        }
        let done = plan
            .iter()
            .filter(|entry| entry.status == PlanStatus::Completed)
            .count();
        let current = plan
            .iter()
            .find(|entry| entry.status == PlanStatus::InProgress)
            .or_else(|| {
                plan.iter()
                    .find(|entry| entry.status == PlanStatus::Pending)
            })
            .map_or_else(|| "Done".to_owned(), |entry| entry.content.clone());
        let open = self.plan_open;
        let summary = div()
            .id("agent-plan")
            .test_id("agent-plan")
            .flex()
            .items_center()
            .gap_1p5()
            .px_2()
            .py_1()
            .cursor_pointer()
            .hover(move |style| style.bg(theme.hover))
            .child(icon(
                if open {
                    Icon::ChevronDown
                } else {
                    Icon::ChevronRight
                },
                theme.faint,
            ))
            .child(div().text_color(theme.muted).child("Plan"))
            .when(!open, |summary| {
                summary.child(div().flex_1().min_w_0().truncate().child(current))
            })
            .when(open, |summary| summary.child(div().flex_1()))
            .child(
                div()
                    .text_color(theme.faint)
                    .child(format!("{done} of {}", plan.len())),
            )
            .on_click(cx.listener(|this, _, _, cx| {
                this.plan_open = !this.plan_open;
                cx.notify();
            }));
        Some(
            div()
                .flex()
                .flex_col()
                .flex_none()
                .mx_2()
                .mt_2()
                .rounded(RADIUS)
                .border_1()
                .border_color(theme.border)
                .bg(theme.elevated)
                .text_size(SMALL_FONT_SIZE)
                .overflow_hidden()
                .child(summary)
                .when(open, |card| {
                    card.child(
                        div()
                            .flex()
                            .flex_col()
                            .gap_1()
                            .px_2()
                            .pb_1p5()
                            .children(plan.iter().map(step)),
                    )
                }),
        )
    }
}

fn step(entry: &PlanEntry) -> impl IntoElement {
    let theme = theme();
    let (marker, color) = match entry.status {
        PlanStatus::Completed => (
            icon(Icon::Check, theme.success).into_any_element(),
            theme.faint,
        ),
        PlanStatus::InProgress => (
            div()
                .size(gpui::px(15.0))
                .flex()
                .items_center()
                .justify_center()
                .child(div().size(gpui::px(7.0)).rounded_full().bg(theme.accent))
                .into_any_element(),
            theme.text,
        ),
        PlanStatus::Pending => (
            div()
                .size(gpui::px(15.0))
                .flex()
                .items_center()
                .justify_center()
                .child(
                    div()
                        .size(gpui::px(7.0))
                        .rounded_full()
                        .border_1()
                        .border_color(theme.faint),
                )
                .into_any_element(),
            theme.muted,
        ),
    };
    div().flex().gap_1p5().child(marker).child(
        div()
            .flex_1()
            .text_color(color)
            .child(entry.content.clone()),
    )
}
