//! What the panel shows before an agent runs: turning on the live socket, picking an agent, and
//! why an agent could not start.

use gpui::{Context, IntoElement, SharedString, div, prelude::*};

use super::AgentPanel;
use super::launch::{self, Setup};
use crate::theme::{RADIUS, SMALL_FONT_SIZE, theme};
use crate::ui::button::button;
use crate::ui::test_id::TestId as _;

impl AgentPanel {
    pub(super) fn setup_view(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let settings = self.session.read(cx).settings();
        let content = match launch::setup(settings) {
            Setup::AllowEdits => card(
                "Let agents edit your photos",
                "The agent sees and edits photos through Rohditor's tools. They need \
                 \"Allow agents to edit open photos\", which you can turn off again in the \
                 settings. Every edit is an undo step.",
            )
            .child(div().flex().child(button(
                "allow-agent-edits",
                "Turn On",
                cx.listener(|this, _, _, cx| this.allow_agent_edits(cx)),
            )))
            .into_any_element(),
            Setup::ChooseAgent => self.agent_choices(cx).into_any_element(),
            Setup::Ready(agent) => {
                let text = self
                    .launch_error
                    .clone()
                    .unwrap_or_else(|| format!("{} starts when the panel opens.", agent.name));
                card("The agent is not running", text)
                    .child(div().flex().child(button(
                        "restart-agent",
                        "Start",
                        cx.listener(|this, _, _, cx| this.restart(cx)),
                    )))
                    .into_any_element()
            }
        };
        div()
            .id("agent-setup")
            .flex()
            .flex_col()
            .flex_1()
            .min_h_0()
            .overflow_y_scroll()
            .p_3()
            .child(content)
    }

    /// The first-run choice of an agent, each with what it still needs installed.
    fn agent_choices(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let theme = theme();
        let agents = launch::choices(self.session.read(cx).settings());
        let rows = agents.into_iter().map(|agent| {
            let hint = launch::install_hint(&agent);
            let id = agent.id.clone();
            div()
                .id(SharedString::from(format!("agent-choice:{}", agent.id)))
                .test_id(format!("agent-choice:{}", agent.id))
                .flex()
                .flex_col()
                .gap_0p5()
                .px_2()
                .py_1p5()
                .rounded(RADIUS)
                .border_1()
                .border_color(theme.border)
                .bg(theme.element)
                .cursor_pointer()
                .hover(move |style| style.bg(theme.hover))
                .child(agent.name.clone())
                .child(
                    div()
                        .text_size(SMALL_FONT_SIZE)
                        .text_color(if hint.is_some() {
                            theme.warning
                        } else {
                            theme.muted
                        })
                        .child(hint.unwrap_or("Ready to start")),
                )
                .on_click(cx.listener(move |this, _, _, cx| this.choose_agent(id.clone(), cx)))
        });
        card(
            "Choose an agent",
            "Rohditor starts the agent on this computer and gives it tools to see and edit \
             your photos, and nothing else. Claude and Codex are fetched by npx on their first \
             start and sign in with your own account.",
        )
        .child(div().flex().flex_col().gap_1().children(rows))
    }

    /// A note above the message box while the agent cannot reach the photos.
    pub(super) fn edits_warning(&self, cx: &mut Context<Self>) -> Option<impl IntoElement + use<>> {
        let theme = theme();
        let allowed = self.session.read(cx).settings().allow_agent_edits();
        (self.running.is_some() && !allowed).then(|| {
            div()
                .flex()
                .flex_none()
                .items_center()
                .gap_2()
                .mx_2()
                .mt_2()
                .px_2()
                .py_1p5()
                .rounded(RADIUS)
                .border_1()
                .border_color(theme.warning)
                .text_size(SMALL_FONT_SIZE)
                .child(
                    div()
                        .flex_1()
                        .child("The agent cannot see or edit photos while agent edits are off."),
                )
                .child(button(
                    "allow-agent-edits",
                    "Turn On",
                    cx.listener(|this, _, _, cx| this.allow_agent_edits(cx)),
                ))
        })
    }
}

/// A titled box with an explanation, for the setup steps.
fn card(title: &'static str, text: impl Into<SharedString>) -> gpui::Div {
    let theme = theme();
    div()
        .flex()
        .flex_col()
        .gap_2()
        .p_3()
        .rounded(RADIUS)
        .border_1()
        .border_color(theme.border)
        .bg(theme.elevated)
        .child(div().font_weight(gpui::FontWeight::SEMIBOLD).child(title))
        .child(
            div()
                .text_size(SMALL_FONT_SIZE)
                .text_color(theme.muted)
                .child(text.into()),
        )
}
