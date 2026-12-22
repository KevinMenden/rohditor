//! What a paste did to each photo, shown when it ends.

use gpui::{
    App, Context, DismissEvent, EventEmitter, FocusHandle, Focusable, IntoElement, Render, Role,
    SharedString, Window, div, prelude::*, px,
};
use rohditor_engine::copy_paste::{PasteOutcome, PhotoPaste};

use crate::theme::{SMALL_FONT_SIZE, theme};
use crate::ui::button::button;
use crate::ui::keys::{Cancel, Confirm};
use crate::ui::test_id::TestId as _;

pub struct PasteSummaryDialog {
    focus: FocusHandle,
    photos: Vec<PhotoPaste>,
}

impl EventEmitter<DismissEvent> for PasteSummaryDialog {}

impl Focusable for PasteSummaryDialog {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

impl PasteSummaryDialog {
    pub fn new(photos: Vec<PhotoPaste>, cx: &mut Context<Self>) -> Self {
        Self {
            focus: cx.focus_handle(),
            photos,
        }
    }
}

/// The result in one line: how many photos got the settings, and what became of the rest.
fn headline(photos: &[PhotoPaste]) -> String {
    let count = |wanted: fn(&PasteOutcome) -> bool| {
        photos.iter().filter(|paste| wanted(&paste.outcome)).count()
    };
    let pasted = count(|outcome| matches!(outcome, PasteOutcome::Pasted));
    let unchanged = count(|outcome| matches!(outcome, PasteOutcome::Unchanged));
    let failed = count(|outcome| matches!(outcome, PasteOutcome::Failed(_)));
    let noun = if photos.len() == 1 { "photo" } else { "photos" };
    let mut line = format!("Pasted onto {pasted} of {} {noun}", photos.len());
    if unchanged > 0 {
        line.push_str(&format!(", {unchanged} already had them"));
    }
    if failed > 0 {
        line.push_str(&format!(", {failed} failed"));
    }
    line
}

/// The photo's file name (with copy label for **Virtual copies**) and what became of it.
fn line(paste: &PhotoPaste) -> (String, String, bool) {
    let base = paste
        .photo
        .path()
        .file_name()
        .unwrap_or(paste.photo.path().as_os_str());
    let base = base.to_string_lossy();
    let name = match paste.photo.copy_label() {
        Some(label) => format!("{base} ({label})"),
        None => base.into_owned(),
    };
    match &paste.outcome {
        PasteOutcome::Pasted => (name, "Pasted".to_owned(), false),
        PasteOutcome::Unchanged => (name, "Already had these settings".to_owned(), false),
        PasteOutcome::Failed(reason) => (name, format!("Failed: {reason}"), true),
    }
}

impl Render for PasteSummaryDialog {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = theme();
        let rows = self.photos.iter().map(|paste| {
            let (name, what, failed) = line(paste);
            let color = if failed { theme.error } else { theme.muted };
            div()
                .flex()
                .justify_between()
                .gap_3()
                .child(div().child(SharedString::from(name)))
                .child(div().text_color(color).child(SharedString::from(what)))
        });
        div()
            .id("paste-summary")
            .role(Role::Dialog)
            .aria_label("Paste result")
            .test_id("paste-summary")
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
            .child(headline(&self.photos))
            .child(
                div()
                    .id("paste-photos")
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
    use std::path::PathBuf;

    use super::*;

    fn paste(name: &str, outcome: PasteOutcome) -> PhotoPaste {
        PhotoPaste {
            photo: rohditor_catalog::PhotoId::original(PathBuf::from("/photos").join(name)),
            outcome,
        }
    }

    #[test]
    fn the_headline_counts_what_became_of_the_photos() {
        let photos = [
            paste("A.ARW", PasteOutcome::Pasted),
            paste("B.ARW", PasteOutcome::Unchanged),
            paste(
                "C.ARW",
                PasteOutcome::Failed("the photo does not exist".into()),
            ),
            paste("D.ARW", PasteOutcome::Pasted),
        ];
        assert_eq!(
            headline(&photos),
            "Pasted onto 2 of 4 photos, 1 already had them, 1 failed"
        );
        assert_eq!(headline(&photos[..1]), "Pasted onto 1 of 1 photo");
    }

    #[test]
    fn a_failure_is_explained_with_its_reason() {
        let failed = paste("C.ARW", PasteOutcome::Failed("no sidecar".into()));
        assert_eq!(
            line(&failed),
            ("C.ARW".to_owned(), "Failed: no sidecar".to_owned(), true)
        );
    }
}
