//! Writing the smart previews of a folder: the command, and the status bar's progress and result.

use std::path::{Path, PathBuf};

use gpui::{Context, IntoElement, div, prelude::*};
use rohditor_engine::smart_previews::FolderSummary;

use super::Workspace;
use crate::assets::Icon;
use crate::session::FolderPreviews;
use crate::theme::theme;
use crate::ui::button::icon_button;
use crate::ui::test_id::TestId as _;
use crate::ui::tooltip::tooltip;

/// The tooltip names no more photos than this.
const NAMED_FAILURES: usize = 5;

/// "Writing smart previews: 3 of 20", or how it ended.
fn describe(progress: &FolderPreviews) -> String {
    match progress {
        FolderPreviews::Running {
            cancelling: true, ..
        } => "Cancelling the smart previews…".to_owned(),
        FolderPreviews::Running { total: None, .. } => "Looking for photos…".to_owned(),
        FolderPreviews::Running {
            done,
            total: Some(total),
            ..
        } => {
            // `done` counts the photos before the current one.
            let number = (done + 1).min(*total);
            format!("Writing smart previews: {number} of {total}")
        }
        FolderPreviews::Ended(Ok(summary)) => describe_end(summary),
        FolderPreviews::Ended(Err(error)) => format!("No smart previews were written: {error}"),
    }
}

/// "Smart previews: 12 written, 3 up to date, 1 rejected skipped, 2 failed".
fn describe_end(summary: &FolderSummary) -> String {
    let start = if summary.cancelled {
        "Smart previews cancelled"
    } else if summary.total == 0 && summary.unreadable_folders == 0 {
        return "No RAW photos found for smart previews".to_owned();
    } else {
        "Smart previews"
    };
    let unreadable = match summary.unreadable_folders {
        1 => "subfolder could not be read",
        _ => "subfolders could not be read",
    };
    let others = [
        (summary.up_to_date, "up to date"),
        (summary.rejected, "rejected skipped"),
        (summary.failed.len(), "failed"),
        (summary.unreadable_folders, unreadable),
    ];
    let others: String = (others.into_iter())
        .filter(|(count, _)| *count > 0)
        .map(|(count, what)| format!(", {count} {what}"))
        .collect();
    format!("{start}: {} written{others}", summary.written)
}

/// The photos that failed, and why.
fn failures(progress: &FolderPreviews) -> Option<String> {
    let FolderPreviews::Ended(Ok(summary)) = progress else {
        return None;
    };
    let mut lines: Vec<_> = (summary.failed.iter().take(NAMED_FAILURES))
        .map(|(photo, reason)| {
            let name = photo.file_name().unwrap_or(photo.as_os_str());
            format!("{}: {reason}", name.to_string_lossy())
        })
        .collect();
    let more = summary.failed.len().saturating_sub(NAMED_FAILURES);
    if more > 0 {
        lines.push(format!("and {more} more"));
    }
    (!lines.is_empty()).then(|| lines.join("\n"))
}

/// Whether something did not get its smart preview.
fn has_problem(progress: &FolderPreviews) -> bool {
    match progress {
        FolderPreviews::Running { .. } => false,
        FolderPreviews::Ended(Ok(summary)) => {
            !summary.failed.is_empty() || summary.unreadable_folders > 0
        }
        FolderPreviews::Ended(Err(_)) => true,
    }
}

impl Workspace {
    /// Write the smart previews of `folder`, or else of the folder shown.
    pub(super) fn write_smart_previews(&mut self, folder: Option<PathBuf>, cx: &mut Context<Self>) {
        let folder = folder.or_else(|| self.library.read(cx).folder().map(Path::to_owned));
        let Some(folder) = folder else {
            return self.toast_failure(Err("Show a folder first.".to_owned()), cx);
        };
        if self.session.read(cx).writing_folder_previews() {
            let text = "The smart previews of a folder are already being written.";
            return self.toast_failure(Err(text.to_owned()), cx);
        }
        self.session
            .update(cx, |session, cx| session.write_folder_previews(folder, cx));
    }

    /// The progress and the cancel button, and at the end the result until it is dismissed.
    pub(super) fn smart_previews_status(
        &self,
        cx: &Context<Self>,
    ) -> Option<impl IntoElement + use<>> {
        let theme = theme();
        let progress = self.session.read(cx).folder_previews()?;
        let color = if has_problem(progress) {
            theme.warning
        } else {
            theme.muted
        };
        let failures = failures(progress);
        let text = div()
            .id("smart-previews-text")
            .text_color(color)
            .child(describe(progress))
            .when_some(failures, |text, failures| {
                text.tooltip(tooltip(failures, None))
            });
        let session = self.session.clone();
        let button = match progress {
            FolderPreviews::Running { cancelling, .. } => icon_button(
                "cancel-smart-previews",
                Icon::Close,
                "Cancel the smart previews",
                !cancelling,
                move |_, _, cx| {
                    session.update(cx, |session, cx| session.cancel_folder_previews(cx));
                },
            ),
            FolderPreviews::Ended(_) => icon_button(
                "dismiss-smart-previews",
                Icon::Close,
                "Dismiss",
                true,
                move |_, _, cx| {
                    session.update(cx, |session, cx| session.dismiss_folder_previews(cx));
                },
            ),
        };
        Some(
            div()
                .test_id("smart-previews-status")
                .flex()
                .flex_none()
                .items_center()
                .gap_1()
                .child(text)
                .child(button),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_photo_being_written_is_counted_from_one() {
        let running = |done, total, cancelling| {
            describe(&FolderPreviews::Running {
                done,
                total,
                cancelling,
            })
        };
        assert_eq!(running(0, None, false), "Looking for photos…");
        assert_eq!(
            running(2, Some(20), false),
            "Writing smart previews: 3 of 20"
        );
        assert_eq!(
            running(20, Some(20), false),
            "Writing smart previews: 20 of 20"
        );
        assert_eq!(running(2, Some(20), true), "Cancelling the smart previews…");
    }

    #[test]
    fn the_end_names_what_happened_and_which_photos_failed() {
        let mut summary = FolderSummary {
            total: 3,
            written: 3,
            ..FolderSummary::default()
        };
        let ended = |summary: &FolderSummary| FolderPreviews::Ended(Ok(summary.clone()));
        assert_eq!(describe(&ended(&summary)), "Smart previews: 3 written");
        assert_eq!(failures(&ended(&summary)), None);

        let failed = |name: &str| (Path::new("/photos").join(name), "damaged".to_owned());
        summary = FolderSummary {
            total: 20,
            written: 2,
            up_to_date: 4,
            rejected: 1,
            failed: ["a", "b", "c", "d", "e", "f"].map(failed).to_vec(),
            unreadable_folders: 1,
            cancelled: true,
        };
        assert_eq!(
            describe(&ended(&summary)),
            "Smart previews cancelled: 2 written, 4 up to date, 1 rejected skipped, 6 failed, \
             1 subfolder could not be read"
        );
        assert_eq!(
            failures(&ended(&summary)).as_deref(),
            Some("a: damaged\nb: damaged\nc: damaged\nd: damaged\ne: damaged\nand 1 more")
        );
        assert_eq!(
            describe(&ended(&FolderSummary::default())),
            "No RAW photos found for smart previews"
        );
    }
}
