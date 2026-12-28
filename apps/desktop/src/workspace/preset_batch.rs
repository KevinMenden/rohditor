//! Applying a preset to the selected photos: choosing it, the progress and the result.

use gpui::{AppContext as _, Context, IntoElement, Window, div, prelude::*};
use rohditor_engine::presets::batch::PresetOutcome;
use rohditor_sidecar::PhotoId;

use super::Workspace;
use crate::assets::Icon;
use crate::panels::develop::preset_list;
use crate::panels::photo_results::{PhotoResultsDialog, ResultRow};
use crate::session::{PhotoPreset, PresetProgress};
use crate::theme::theme;
use crate::ui::button::icon_button;
use crate::ui::overlays::ToastKind;
use crate::ui::test_id::TestId as _;

/// What the batch is doing: `Applying "Warm": 3 of 20`.
fn describe(progress: &PresetProgress) -> String {
    if progress.cancelling {
        return "Cancelling the preset…".to_owned();
    }
    let PresetProgress {
        preset,
        total,
        current,
        ..
    } = progress;
    format!("Applying \"{preset}\": {current} of {total}")
}

/// The result in one line: how many photos got the preset, and what became of the rest.
fn headline(photos: &[PhotoPreset]) -> String {
    let count = |wanted: fn(Option<&PresetOutcome>) -> bool| {
        (photos.iter())
            .filter(|entry| wanted(entry.outcome.as_ref()))
            .count()
    };
    let applied = count(|outcome| {
        matches!(
            outcome,
            Some(PresetOutcome::Applied | PresetOutcome::AppliedWithoutAutoTone)
        )
    });
    let noun = if photos.len() == 1 { "photo" } else { "photos" };
    let mut line = format!("Applied to {applied} of {} {noun}", photos.len());
    for (number, what) in [
        (
            count(|outcome| matches!(outcome, Some(PresetOutcome::Unchanged))),
            "already had it",
        ),
        (
            count(|outcome| matches!(outcome, Some(PresetOutcome::Failed(_)))),
            "failed",
        ),
        (count(|outcome| outcome.is_none()), "cancelled"),
    ] {
        if number > 0 {
            line.push_str(&format!(", {number} {what}"));
        }
    }
    line
}

const NO_AUTO_TONE: &str = "Applied without Auto tone: there is nothing to measure";

fn row(entry: &PhotoPreset) -> ResultRow {
    let photo = &entry.photo;
    match &entry.outcome {
        Some(PresetOutcome::Applied) => ResultRow::done(photo, "Applied"),
        Some(PresetOutcome::AppliedWithoutAutoTone) => ResultRow::done(photo, NO_AUTO_TONE),
        Some(PresetOutcome::Unchanged) => ResultRow::done(photo, "Already had these settings"),
        Some(PresetOutcome::Failed(reason)) => ResultRow::failed(photo, reason),
        None => ResultRow::done(photo, "Cancelled"),
    }
}

impl Workspace {
    /// Choose a preset for the selected photos, or else the open photo.
    pub(super) fn choose_preset_for_selection(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let mut photos = self.library.read(cx).selected_photos();
        if photos.is_empty() {
            photos.extend(self.open_photo_id(cx));
        }
        if photos.is_empty() {
            return self.toast_error("Select the photos to apply a preset to.", cx);
        }
        let presets = self.session.read(cx).presets();
        if presets.is_empty() {
            return self.toast_error("There are no presets yet. Save one from a photo first.", cx);
        }
        let session = self.session.clone();
        let list = preset_list(
            "Apply preset to the selected photos",
            &presets,
            None,
            cx,
            move |key, cx| {
                let photos = photos.clone();
                session.update(cx, |session, cx| session.apply_preset_to(photos, key, cx));
            },
        );
        self.overlays.update(cx, |overlays, cx| {
            overlays.show_dialog(list, window, cx);
        });
    }

    /// The progress and the cancel button of the running batch, if there is one.
    pub(super) fn preset_status(&self, cx: &Context<Self>) -> Option<impl IntoElement + use<>> {
        let progress = self.session.read(cx).preset_batch()?.clone();
        let session = self.session.clone();
        Some(
            div()
                .test_id("preset-status")
                .flex()
                .flex_none()
                .items_center()
                .gap_1()
                .child(div().text_color(theme().muted).child(describe(&progress)))
                .child(icon_button(
                    "cancel-preset",
                    Icon::Close,
                    "Cancel applying the preset",
                    !progress.cancelling,
                    move |_, _, cx| {
                        session.update(cx, |session, cx| session.cancel_preset_batch(cx));
                    },
                )),
        )
    }

    /// Tell what a preset did: a toast for one photo, a list for several.
    pub(super) fn preset_applied(
        &mut self,
        result: &Result<Vec<PhotoPreset>, String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let photos = match result {
            Ok(photos) => photos,
            Err(problem) => return self.toast_error(problem, cx),
        };
        let applied: Vec<PhotoId> = (photos.iter())
            .filter(|entry| {
                matches!(
                    entry.outcome,
                    Some(PresetOutcome::Applied | PresetOutcome::AppliedWithoutAutoTone)
                )
            })
            .map(|entry| entry.photo.clone())
            .collect();
        self.library.update(cx, |library, _| {
            for photo in applied {
                library.notify_sidecar_saved(photo);
            }
        });
        let open = self.open_photo_id(cx);
        self.overlays
            .update(cx, |overlays, cx| match photos.as_slice() {
                [one] => {
                    let is_open = open.as_ref() == Some(&one.photo);
                    let (kind, text) = match &one.outcome {
                        // The open photo shows it, or says so itself.
                        Some(PresetOutcome::Applied | PresetOutcome::Unchanged) if is_open => {
                            return;
                        }
                        None => return,
                        Some(PresetOutcome::Applied) => {
                            (ToastKind::Success, "Applied the preset".to_owned())
                        }
                        Some(PresetOutcome::AppliedWithoutAutoTone) => {
                            (ToastKind::Success, NO_AUTO_TONE.to_owned())
                        }
                        Some(PresetOutcome::Unchanged) => (
                            ToastKind::Success,
                            "The photo already has these settings".to_owned(),
                        ),
                        Some(PresetOutcome::Failed(reason)) => (
                            ToastKind::Error,
                            format!("Could not apply the preset: {reason}"),
                        ),
                    };
                    overlays.toast(kind, text, cx);
                }
                _ => {
                    let rows = photos.iter().map(row).collect();
                    let headline = headline(photos);
                    let dialog = cx.new(|cx| {
                        PhotoResultsDialog::new(
                            "preset-summary",
                            "Preset result",
                            headline,
                            rows,
                            cx,
                        )
                    });
                    overlays.show_dialog(dialog, window, cx);
                }
            });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_headline_counts_what_became_of_the_photos() {
        let photos: Vec<_> = [
            Some(PresetOutcome::Applied),
            Some(PresetOutcome::AppliedWithoutAutoTone),
            Some(PresetOutcome::Unchanged),
            Some(PresetOutcome::Failed("it is damaged".to_owned())),
            None,
        ]
        .into_iter()
        .map(|outcome| PhotoPreset {
            photo: PhotoId::original("/photos/A.ARW"),
            outcome,
        })
        .collect();
        assert_eq!(
            headline(&photos),
            "Applied to 2 of 5 photos, 1 already had it, 1 failed, 1 cancelled"
        );
        assert_eq!(headline(&photos[..1]), "Applied to 1 of 1 photo");
    }

    #[test]
    fn the_progress_names_the_preset() {
        let mut progress = PresetProgress {
            preset: "Warm".to_owned(),
            total: 20,
            current: 3,
            cancelling: false,
        };
        assert_eq!(describe(&progress), "Applying \"Warm\": 3 of 20");
        progress.cancelling = true;
        assert_eq!(describe(&progress), "Cancelling the preset…");
    }
}
