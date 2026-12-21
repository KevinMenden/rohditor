//! The message box at the bottom: the text, the agent to talk to, and Send or Stop.

use gpui::{Context, IntoElement, div, prelude::*, px};
use rohditor_agent::{ConfigCategory, ConfigOption, SessionModes};

use super::{AgentPanel, accepts_messages, launch};
use crate::assets::Icon;
use crate::panels::thumbnails::DraggedPhoto;
use crate::theme::{RADIUS, SMALL_FONT_SIZE, theme};
use crate::ui::button::icon_button;
use crate::ui::dropdown::dropdown;
use crate::ui::keys::{Cancel, Confirm};
use crate::ui::menu::MenuEntry;
use crate::ui::test_id::TestId as _;
use crate::ui::text_input;

impl AgentPanel {
    pub(super) fn composer_view(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let theme = theme();
        let active = self.connection().and_then(|connection| {
            connection.read(|state| {
                let thread = state.thread(self.active?)?;
                Some((
                    thread.status,
                    thread.modes.clone(),
                    thread.config_options.clone(),
                ))
            })
        });
        let status = active.as_ref().map(|(status, _, _)| *status);
        let generating = status == Some(rohditor_agent::ThreadStatus::Generating);
        let ready = status.is_some_and(accepts_messages);
        let has_content =
            !self.composer.read(cx).text().trim().is_empty() || !self.mentions.is_empty();
        let has_mode_option = active.as_ref().is_some_and(|(_, _, options)| {
            options
                .iter()
                .any(|option| option.category == Some(ConfigCategory::Mode))
        });
        let mode_picker = active.as_ref().and_then(|(_, modes, _)| {
            let modes = modes.as_ref()?;
            (!has_mode_option && !modes.available.is_empty()).then(|| self.mode_dropdown(modes, cx))
        });
        let option_pickers: Vec<_> = active
            .as_ref()
            .map(|(_, _, options)| {
                options
                    .iter()
                    .filter(|option| !option.choices.is_empty())
                    .map(|option| self.config_option_dropdown(option, cx))
                    .collect()
            })
            .unwrap_or_default();
        let chips: Vec<_> = self
            .mentions
            .iter()
            .map(|mention| {
                let path = mention.path.clone();
                super::mentions::composer_mention_chip(
                    &mention.name,
                    cx.listener(move |this, _, window, cx| this.remove_mention(&path, window, cx)),
                )
            })
            .collect();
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
                ready && has_content,
                cx.listener(|this, _, _, cx| this.send(cx)),
            )
            .when(ready && has_content, |button| button.bg(theme.selected))
        };
        let accent = theme.accent;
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
            .drag_over::<DraggedPhoto>(move |style, _, _, _| style.border_color(accent))
            .on_drop(cx.listener(|this, dragged: &DraggedPhoto, window, cx| {
                this.drop_photo(dragged, window, cx);
            }))
            .capture_action(cx.listener(|this, _: &text_input::Up, _, cx| {
                if this.step_mention(-1, cx) {
                    cx.stop_propagation();
                }
            }))
            .capture_action(cx.listener(|this, _: &text_input::Down, _, cx| {
                if this.step_mention(1, cx) {
                    cx.stop_propagation();
                }
            }))
            .on_action(cx.listener(|this, _: &Confirm, window, cx| {
                if !this.confirm_mention(window, cx) {
                    this.send(cx);
                }
            }))
            .on_action(cx.listener(move |this, _: &Cancel, window, cx| {
                if this.dismiss_mention(cx) {
                    return;
                }
                if generating {
                    this.stop(cx);
                } else {
                    window.dispatch_action(Box::new(crate::actions::FocusPhoto), cx);
                }
            }))
            .when(!chips.is_empty(), |composer| {
                composer.child(div().flex().flex_wrap().gap_1().children(chips))
            })
            .child(
                div()
                    .test_id("agent-message")
                    .min_h(px(20.0))
                    .child(self.composer.clone()),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap_2()
                    .text_size(SMALL_FONT_SIZE)
                    .child(
                        div()
                            .flex()
                            .flex_wrap()
                            .items_center()
                            .gap_1()
                            .flex_1()
                            .min_w_0()
                            .child(self.agent_dropdown(cx))
                            .children(mode_picker)
                            .children(option_pickers),
                    )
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

    /// The session mode reported by the agent (`session/set_mode`).
    fn mode_dropdown(
        &self,
        modes: &SessionModes,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let current = modes.current.clone();
        let value = modes.current_name().to_owned();
        let available = modes.available.clone();
        let panel = cx.entity().downgrade();
        dropdown(
            "agent-mode",
            "Mode",
            value,
            self.overlays.clone(),
            move |_, _| {
                available
                    .iter()
                    .map(|mode| {
                        let (panel, id) = (panel.clone(), mode.id.clone());
                        MenuEntry::new(mode.name.clone(), move |_, cx| {
                            let id = id.clone();
                            let _ = panel.update(cx, |panel, cx| panel.choose_mode(id, cx));
                        })
                        .checked(current == mode.id)
                    })
                    .collect()
            },
        )
    }

    /// A select configuration option reported by the agent (`session/set_config_option`), such
    /// as the model picker.
    fn config_option_dropdown(
        &self,
        option: &ConfigOption,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let config_id = option.id.clone();
        let current = option.current.clone();
        let value = option.current_name().to_owned();
        let choices = option.choices.clone();
        let panel = cx.entity().downgrade();
        dropdown(
            format!("agent-option:{}", option.id),
            option.name.clone(),
            value,
            self.overlays.clone(),
            move |_, _| {
                choices
                    .iter()
                    .map(|choice| {
                        let (panel, config_id, value) =
                            (panel.clone(), config_id.clone(), choice.value.clone());
                        MenuEntry::new(choice.name.clone(), move |_, cx| {
                            let (config_id, value) = (config_id.clone(), value.clone());
                            let _ = panel.update(cx, |panel, cx| {
                                panel.choose_config_option(config_id, value, cx)
                            });
                        })
                        .checked(current == choice.value)
                    })
                    .collect()
            },
        )
    }
}
