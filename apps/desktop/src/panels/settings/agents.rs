//! The fields for the command of the user's own **Agent**.

use gpui::{AnyElement, App, Context, Entity, div, prelude::*, px};

use super::SettingsDialog;
use super::agent_command::CommandText;
use crate::panels::agent::custom_agent_hint;
use crate::session::Session;
use crate::theme::{RADIUS, SMALL_FONT_SIZE, theme};
use crate::ui::keys::Confirm;
use crate::ui::test_id::TestId as _;
use crate::ui::text_input::{Changed, TextInput};

pub(super) struct AgentInputs {
    program: Entity<TextInput>,
    arguments: Entity<TextInput>,
    environment: Entity<TextInput>,
}

impl AgentInputs {
    /// Inputs with the saved command; what is typed is saved at once, like every setting.
    pub fn new(session: &Entity<Session>, cx: &mut Context<SettingsDialog>) -> Self {
        let saved = session.read(cx).settings().custom_agent();
        let text = saved.map(CommandText::new).unwrap_or_default();
        let inputs = Self {
            program: cx.new(|cx| {
                TextInput::new("Program", "A program's name or full path", text.program, cx)
            }),
            arguments: cx.new(|cx| TextInput::new("Arguments", "--acp", text.arguments, cx)),
            environment: cx.new(|cx| {
                TextInput::new("Environment", "NAME=value", text.environment, cx).multiline(2, 6)
            }),
        };
        for input in [&inputs.program, &inputs.arguments, &inputs.environment] {
            cx.subscribe(input, |dialog, _, _: &Changed, cx| {
                dialog.save_custom_agent(cx);
            })
            .detach();
        }
        inputs
    }

    fn text(&self, cx: &App) -> CommandText {
        let text = |input: &Entity<TextInput>| input.read(cx).text().to_owned();
        CommandText {
            program: text(&self.program),
            arguments: text(&self.arguments),
            environment: text(&self.environment),
        }
    }
}

impl SettingsDialog {
    /// Save the command, unless the fields have a mistake: then the last good one stays.
    fn save_custom_agent(&self, cx: &mut Context<Self>) {
        if let Ok(command) = self.agent.text(cx).parse() {
            self.session.update(cx, |session, cx| {
                session.change_settings(|settings| settings.set_custom_agent(command), cx);
            });
        }
        // Also show or clear the problem below the fields.
        cx.notify();
    }

    pub(super) fn custom_agent_fields(&self, cx: &App) -> AnyElement {
        let theme = theme();
        let problem = match self.agent.text(cx).parse() {
            Ok(command) => {
                command.and_then(|command| custom_agent_hint(&command).map(str::to_owned))
            }
            Err(error) => Some(error),
        };
        let environment = self.agent.environment.clone();
        div()
            .flex()
            .flex_col()
            .gap_1p5()
            .pt_2()
            .child(field("Program", &self.agent.program))
            .child(field("Arguments", &self.agent.arguments))
            .child(
                field("Environment", &self.agent.environment)
                    // Nothing here is confirmed with Enter, so it starts the next variable.
                    .on_action(move |_: &Confirm, _, cx| {
                        environment.update(cx, |input, cx| input.insert("\n", cx));
                    }),
            )
            .children(problem.map(|problem| {
                div()
                    .test_id("custom-agent-problem")
                    .relative()
                    .text_size(SMALL_FONT_SIZE)
                    .text_color(theme.warning)
                    .child(problem)
            }))
            .into_any_element()
    }
}

/// An input over the full width of the pane, with its label on the left.
fn field(label: &'static str, input: &Entity<TextInput>) -> gpui::Div {
    let theme = theme();
    div()
        .flex()
        .items_start()
        .gap_2()
        .child(
            div()
                .flex_none()
                .w(px(90.0))
                .pt_1()
                .text_color(theme.muted)
                .child(label),
        )
        .child(
            div()
                .test_id(format!("custom-agent:{label}"))
                .relative()
                .flex()
                .flex_1()
                .min_w_0()
                .px_2()
                .py_1()
                .rounded(RADIUS)
                .bg(theme.editor)
                .border_1()
                .border_color(theme.border)
                .child(input.clone()),
        )
}
