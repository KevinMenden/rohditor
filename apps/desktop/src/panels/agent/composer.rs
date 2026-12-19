//! The message box at the bottom: the text, the agent to talk to, and Send or Stop.

use gpui::{Context, IntoElement, div, prelude::*, px};

use super::{AgentPanel, accepts_messages, launch};
use crate::assets::Icon;
use crate::theme::{RADIUS, SMALL_FONT_SIZE, theme};
use crate::ui::button::icon_button;
use crate::ui::dropdown::dropdown;
use crate::ui::keys::{Cancel, Confirm};
use crate::ui::menu::MenuEntry;
use crate::ui::test_id::TestId as _;

impl AgentPanel {
    pub(super) fn composer_view(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let theme = theme();
        let status = self.connection().and_then(|connection| {
            connection.read(|state| Some(state.thread(self.active?)?.status))
        });
        let generating = status == Some(rohditor_agent::ThreadStatus::Generating);
        let ready = status.is_some_and(accepts_messages);
        let has_text = !self.composer.read(cx).text().trim().is_empty();
        let send = if generating {
            icon_button(
                "agent-stop",
                Icon::Stop,
                "Stop",
                true,
                cx.listener(|this, _, _, cx| this.stop(cx)),
            )
            .bg(theme.element)
        } else {
            icon_button(
                "agent-send",
                Icon::ArrowUp,
                "Send",
                ready && has_text,
                cx.listener(|this, _, _, cx| this.send(cx)),
            )
            .when(ready && has_text, |button| button.bg(theme.selected))
        };
        div()
            .id("agent-composer")
            .flex()
            .flex_col()
            .flex_none()
            .gap_2()
            .m_2()
            .p_2()
            .rounded(RADIUS)
            .border_1()
            .border_color(theme.border)
            .bg(theme.editor)
            .test_id("agent-composer")
            .on_action(cx.listener(|this, _: &Confirm, _, cx| this.send(cx)))
            .on_action(cx.listener(move |this, _: &Cancel, window, cx| {
                if generating {
                    this.stop(cx);
                } else {
                    window.dispatch_action(Box::new(crate::actions::FocusPhoto), cx);
                }
            }))
            .child(div().min_h(px(20.0)).child(self.composer.clone()))
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .text_size(SMALL_FONT_SIZE)
                    .child(self.agent_dropdown(cx))
                    .child(send),
            )
    }

    /// The agent in use; choosing another starts it in a new thread.
    fn agent_dropdown(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let settings = self.session.read(cx).settings();
        let current = self
            .running
            .as_ref()
            .map(|running| running.agent.id.clone());
        let name = self
            .running
            .as_ref()
            .map_or_else(|| "Agent".to_owned(), |running| running.agent.name.clone());
        let agents = launch::choices(settings);
        let panel = cx.entity().downgrade();
        dropdown(
            "agent",
            "Agent",
            name,
            self.overlays.clone(),
            move |_, _| {
                agents
                    .iter()
                    .map(|agent| {
                        let (panel, id) = (panel.clone(), agent.id.clone());
                        MenuEntry::new(agent.name.clone(), move |_, cx| {
                            let id = id.clone();
                            let _ = panel.update(cx, |panel, cx| panel.choose_agent(id, cx));
                        })
                        .checked(current.as_ref() == Some(&agent.id))
                    })
                    .collect()
            },
        )
    }
}
