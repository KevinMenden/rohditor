//! The status bar's account of the batch export, or the publishing of an album, that is running.

use gpui::{Context, IntoElement, div, prelude::*};

use super::Workspace;
use crate::assets::Icon;
use crate::session::{BatchProgress, PublishedAlbum};
use crate::theme::theme;
use crate::ui::button::icon_button;
use crate::ui::overlays::ToastKind;
use crate::ui::test_id::TestId as _;

/// What the batch is doing: "Exporting 3 of 20: DSC00003.ARW".
pub fn describe(progress: &BatchProgress) -> String {
    if progress.cancelling {
        return "Cancelling the export…".to_owned();
    }
    if progress.total == 0 {
        return "Looking for changed photos…".to_owned();
    }
    // `done` counts the photos before the current one.
    let number = (progress.done + 1).min(progress.total);
    let name = progress
        .current
        .as_ref()
        .and_then(|path| path.file_name())
        .map(|name| format!(": {}", name.to_string_lossy()))
        .unwrap_or_default();
    format!("Exporting {number} of {}{name}", progress.total)
}

/// What to say when a publish had nothing to export, or was cancelled before it knew.
pub(super) fn nothing_published(album: &PublishedAlbum, cancelled: bool) -> (ToastKind, String) {
    let name = &album.name;
    if cancelled {
        return (ToastKind::Success, "Publishing was cancelled.".to_owned());
    }
    match (album.up_to_date, album.missing) {
        (0, 0) => (ToastKind::Warning, format!("\"{name}\" has no photos.")),
        (_, 0) => (
            ToastKind::Success,
            format!("Nothing to publish: \"{name}\" is up to date."),
        ),
        (0, _) => (
            ToastKind::Warning,
            format!("Nothing to publish: the photos of \"{name}\" are missing."),
        ),
        (up_to_date, missing) => (
            ToastKind::Warning,
            format!(
                "Nothing to publish: of \"{name}\", {up_to_date} up to date and {missing} missing."
            ),
        ),
    }
}

impl Workspace {
    /// The progress and the cancel button of the running batch, if there is one.
    pub(super) fn batch_status(&self, cx: &Context<Self>) -> Option<impl IntoElement + use<>> {
        let progress = self.session.read(cx).batch()?.clone();
        let session = self.session.clone();
        Some(
            div()
                .test_id("batch-status")
                .flex()
                .flex_none()
                .items_center()
                .gap_1()
                .child(div().text_color(theme().muted).child(describe(&progress)))
                .child(icon_button(
                    "cancel-batch",
                    Icon::Close,
                    "Cancel the export",
                    !progress.cancelling,
                    move |_, _, cx| session.update(cx, |session, cx| session.cancel_batch(cx)),
                )),
        )
    }
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use super::*;

    fn progress(done: usize, current: Option<&str>, cancelling: bool) -> BatchProgress {
        BatchProgress {
            total: 20,
            done,
            current: current.map(|name| PathBuf::from("/photos").join(name)),
            cancelling,
        }
    }

    #[test]
    fn the_photo_being_exported_is_counted_from_one() {
        assert_eq!(describe(&progress(0, None, false)), "Exporting 1 of 20");
        assert_eq!(
            describe(&progress(2, Some("DSC00003.ARW"), false)),
            "Exporting 3 of 20: DSC00003.ARW"
        );
    }

    #[test]
    fn the_count_never_passes_the_total() {
        assert_eq!(
            describe(&progress(20, Some("DSC00020.ARW"), false)),
            "Exporting 20 of 20: DSC00020.ARW"
        );
    }

    #[test]
    fn a_publish_first_looks_for_what_changed() {
        let mut looking = progress(0, None, false);
        looking.total = 0;
        assert_eq!(describe(&looking), "Looking for changed photos…");
    }

    #[test]
    fn a_publish_without_exports_says_why() {
        let said = |up_to_date, missing| {
            let album = PublishedAlbum {
                name: "Norway".to_owned(),
                up_to_date,
                missing,
            };
            nothing_published(&album, false).1
        };
        assert_eq!(said(3, 0), "Nothing to publish: \"Norway\" is up to date.");
        assert_eq!(
            said(3, 2),
            "Nothing to publish: of \"Norway\", 3 up to date and 2 missing."
        );
        assert_eq!(
            said(0, 2),
            "Nothing to publish: the photos of \"Norway\" are missing."
        );
        assert_eq!(said(0, 0), "\"Norway\" has no photos.");
    }

    #[test]
    fn a_cancel_is_acknowledged() {
        assert_eq!(
            describe(&progress(5, Some("DSC00006.ARW"), true)),
            "Cancelling the export…"
        );
    }
}
