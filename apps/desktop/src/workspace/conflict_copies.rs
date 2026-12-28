//! The notice above the photo that its edit has other versions, its **Conflict copies**, and the
//! choice between them.

use gpui::{Context, IntoElement, Role, div, prelude::*};
use rohditor_engine::open_document::OpenDocument;

use super::Workspace;
use crate::panels::develop::DevelopPanel;
use crate::theme::theme;
use crate::ui::button::small_button;
use crate::ui::test_id::TestId as _;

impl Workspace {
    pub(super) fn version_notice(
        &self,
        cx: &mut Context<Self>,
    ) -> Option<impl IntoElement + use<>> {
        let document = self.session.read(cx).document();
        let others = document.map_or(0, OpenDocument::conflict_copies);
        if others == 0 {
            return None;
        }
        let text = if others == 1 {
            "This photo was edited in two places. Compare the versions and keep one; the other is \
             deleted."
                .to_owned()
        } else {
            format!(
                "There are {} versions of this photo's edit. Compare them and keep one; the \
                 others are deleted.",
                others + 1
            )
        };
        let theme = theme();
        let use_other = cx.listener(|this, _, _, cx| {
            // What was typed belongs to the version shown so far.
            this.develop.update(cx, DevelopPanel::save_metadata);
            let used = (this.session).update(cx, |session, cx| session.use_other_version(cx));
            this.develop.update(cx, DevelopPanel::reload_metadata);
            this.toast_failure(used, cx);
        });
        let keep_this = cx.listener(|this, _, _, cx| {
            let kept = (this.session).update(cx, |session, cx| session.keep_this_version(cx));
            this.toast_failure(kept, cx);
        });
        Some(
            div()
                .id("version-notice")
                .role(Role::Status)
                .aria_label(text.clone())
                .test_id("version-notice")
                .flex()
                .flex_none()
                .items_center()
                .gap_2()
                .px_3()
                .py_1()
                .bg(theme.panel)
                .border_b_1()
                .border_color(theme.border)
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .text_color(theme.warning)
                        .child(text),
                )
                .child(small_button(
                    "use-other-version",
                    "Use other version",
                    use_other,
                ))
                .child(small_button(
                    "keep-this-version",
                    "Keep this version",
                    keep_this,
                )),
        )
    }
}
