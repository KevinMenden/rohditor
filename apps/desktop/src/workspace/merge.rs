//! Merging the selected photos: the dialog, the status bar's progress and the result.

use gpui::{Context, IntoElement, Window, div, prelude::*};
use rohditor_engine::merge_photos::{MergeOutcome, MergeStep, distinct_files};
use rohditor_sidecar::PhotoId;

use super::Workspace;
use crate::assets::Icon;
use crate::panels::merge_photos::MergeDialog;
use crate::session::MergeProgress;
use crate::theme::theme;
use crate::ui::button::icon_button;
use crate::ui::overlays::{ToastAction, ToastKind};
use crate::ui::test_id::TestId as _;

/// What the merge is doing: "Merging photo 3 of 7".
fn describe(progress: MergeProgress) -> String {
    if progress.cancelling {
        return "Cancelling the merge…".to_owned();
    }
    match progress.step {
        None => "Merging photos…".to_owned(),
        Some(MergeStep::MeasuringSharpness { number, total }) => {
            format!("Finding the sharpest photo: {number} of {total}")
        }
        Some(MergeStep::Merging { number, total }) => {
            format!("Merging photo {number} of {total}")
        }
        Some(MergeStep::Saving) => "Saving the merged photo…".to_owned(),
    }
}

impl Workspace {
    /// Ask how to merge the selected photos, and then merge them in the background.
    pub(super) fn open_merge(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let photos = distinct_files(self.library.read(cx).selected_photos());
        let problem = if photos.len() < 2 {
            Some("Select at least two photos to merge.")
        } else if self.session.read(cx).merge().is_some() {
            Some("Photos are already being merged.")
        } else {
            None
        };
        if let Some(problem) = problem {
            return self.toast_failure(Err(problem.to_owned()), cx);
        }
        let session = self.session.clone();
        self.overlays.update(cx, |overlays, cx| {
            let dialog = cx.new(|cx| MergeDialog::new(session, photos, cx));
            overlays.show_dialog(dialog, window, cx);
        });
    }

    /// Show the merged photo in the library and offer to open it, or say what went wrong.
    pub(super) fn merge_ended(&mut self, outcome: &MergeOutcome, cx: &mut Context<Self>) {
        let (path, edits_error) = match outcome {
            // The status bar said so when it was asked for.
            MergeOutcome::Cancelled => return,
            MergeOutcome::Failed(error) => {
                let text = format!("The photos were not merged: {error}.");
                return self.toast_failure(Err(text), cx);
            }
            MergeOutcome::Merged { path, edits_error } => (path, edits_error),
        };
        self.library.update(cx, |library, cx| library.refresh(cx));
        if let Some(error) = edits_error {
            let text = format!("The merged photo has no edits: {error}.");
            self.toast_failure(Err(text), cx);
        }
        let name = path.file_name().unwrap_or_default().to_string_lossy();
        let text = format!("Merged the photos into {name}.");
        let photo = PhotoId::original(path);
        let workspace = cx.entity().downgrade();
        let open = ToastAction::new("Open", move |_, cx| {
            // Gone only while the application quits.
            let _ = workspace.update(cx, |this, cx| this.open_merged(&photo, cx));
        });
        self.overlays.update(cx, |overlays, cx| {
            overlays.toast_with_action(ToastKind::Success, text, open, cx);
        });
    }

    fn open_merged(&mut self, photo: &PhotoId, cx: &mut Context<Self>) {
        self.show_editor(cx);
        self.library
            .update(cx, |library, cx| library.select_only(photo, cx));
        self.session
            .update(cx, |session, cx| session.open_photo(photo.clone(), cx));
    }

    /// The progress and the cancel button of the running merge, if there is one.
    pub(super) fn merge_status(&self, cx: &Context<Self>) -> Option<impl IntoElement + use<>> {
        let progress = self.session.read(cx).merge()?;
        let session = self.session.clone();
        Some(
            div()
                .test_id("merge-status")
                .flex()
                .flex_none()
                .items_center()
                .gap_1()
                .child(div().text_color(theme().muted).child(describe(progress)))
                .child(icon_button(
                    "cancel-merge",
                    Icon::Close,
                    "Cancel the merge",
                    !progress.cancelling,
                    move |_, _, cx| session.update(cx, |session, cx| session.cancel_merge(cx)),
                )),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_step_is_described() {
        let step = |step| {
            describe(MergeProgress {
                step,
                cancelling: false,
            })
        };
        assert_eq!(step(None), "Merging photos…");
        let (number, total) = (2, 8);
        assert_eq!(
            step(Some(MergeStep::MeasuringSharpness { number, total })),
            "Finding the sharpest photo: 2 of 8"
        );
        assert_eq!(
            step(Some(MergeStep::Merging { number, total })),
            "Merging photo 2 of 8"
        );
        assert_eq!(step(Some(MergeStep::Saving)), "Saving the merged photo…");
        assert_eq!(
            describe(MergeProgress {
                step: Some(MergeStep::Saving),
                cancelling: true,
            }),
            "Cancelling the merge…"
        );
    }
}
