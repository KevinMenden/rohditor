//! The creator and copyright that exports of photos without their own get.

use gpui::{AnyElement, App, Context, Entity, SharedString, div, prelude::*, px};
use rohditor_engine::export_metadata::ExportCredits;

use super::SettingsDialog;
use crate::session::Session;
use crate::theme::{RADIUS, theme};
use crate::ui::test_id::TestId as _;
use crate::ui::text_input::{Changed, TextInput};

pub(super) struct CreditInputs {
    pub creator: Entity<TextInput>,
    pub copyright: Entity<TextInput>,
}

impl CreditInputs {
    /// Inputs with the saved texts; what is typed is used and saved at once, like every setting.
    pub fn new(session: &Entity<Session>, cx: &mut Context<SettingsDialog>) -> Self {
        let credits = session.read(cx).settings().export_credits().clone();
        let mut input = |label: &'static str, placeholder: &'static str, text: String| {
            let input = cx.new(|cx| TextInput::new(label, placeholder, text, cx));
            cx.subscribe(&input, |dialog, _, _: &Changed, cx| dialog.save_credits(cx))
                .detach();
            input
        };
        Self {
            creator: input("Default creator", "Your name", credits.creator),
            copyright: input("Default copyright", "© Your name", credits.copyright),
        }
    }

    fn credits(&self, cx: &App) -> ExportCredits {
        ExportCredits {
            creator: self.creator.read(cx).text().to_owned(),
            copyright: self.copyright.read(cx).text().to_owned(),
        }
    }
}

impl SettingsDialog {
    fn save_credits(&self, cx: &mut Context<Self>) {
        let credits = self.credits.credits(cx);
        self.session.update(cx, |session, cx| {
            session.change_settings(|settings| settings.set_export_credits(credits), cx);
        });
    }
}

pub(super) fn text_field(
    input: &Entity<TextInput>,
    test_id: impl Into<SharedString>,
) -> AnyElement {
    let theme = theme();
    div()
        .test_id(test_id)
        .relative()
        .flex()
        .items_center()
        .w(px(260.0))
        .h(px(28.0))
        .px_2()
        .rounded(RADIUS)
        .bg(theme.editor)
        .border_1()
        .border_color(theme.border)
        .child(div().flex_1().min_w_0().child(input.clone()))
        .into_any_element()
}
