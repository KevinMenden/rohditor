//! What a batch export or the publishing of an album did, shown when it ends.

use gpui::{
    App, Context, DismissEvent, EventEmitter, FocusHandle, Focusable, IntoElement, Render, Role,
    SharedString, Window, div, prelude::*, px,
};
use rohditor_engine::batch_export::{BatchSummary, FileOutcome};

use crate::session::PublishedAlbum;
use crate::theme::{SMALL_FONT_SIZE, theme};
use crate::ui::button::button;
use crate::ui::keys::{Cancel, Confirm};
use crate::ui::test_id::TestId as _;

pub struct BatchSummaryDialog {
    focus: FocusHandle,
    summary: BatchSummary,
    /// The album, when the batch published one.
    published: Option<PublishedAlbum>,
}

impl EventEmitter<DismissEvent> for BatchSummaryDialog {}

impl Focusable for BatchSummaryDialog {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

impl BatchSummaryDialog {
    pub fn new(
        summary: BatchSummary,
        published: Option<PublishedAlbum>,
        cx: &mut Context<Self>,
    ) -> Self {
        Self {
            focus: cx.focus_handle(),
            summary,
            published,
        }
    }
}

/// The result in one line: how many photos were exported.
fn headline(summary: &BatchSummary) -> String {
    let exported = format!("{} of {}", summary.exported(), summary.total);
    if summary.cancelled {
        format!("Cancelled: exported {exported} photos")
    } else {
        format!("Exported {exported} photos")
    }
}

/// What did not end in a file or not as edited, one line per kind that happened.
fn problems(summary: &BatchSummary) -> Vec<String> {
    let count = |number: usize, what: &str| (number > 0).then(|| format!("{number} {what}"));
    let without_lut = (summary.files.iter())
        .filter(|file| {
            matches!(
                file.outcome,
                FileOutcome::Exported {
                    lut_warning: Some(_),
                    ..
                }
            )
        })
        .count();
    let other_demosaic = (summary.files.iter())
        .filter(|file| {
            matches!(
                file.outcome,
                FileOutcome::Exported {
                    demosaic_warning: Some(_),
                    ..
                }
            )
        })
        .count();
    [
        count(
            other_demosaic,
            "exported with AMaZE, because no model for the neural demosaic is loaded",
        ),
        count(
            without_lut,
            "exported without the LUT of the edit, which could not be loaded",
        ),
        count(summary.skipped(), "skipped because the file already exists"),
        count(summary.failed(), "failed"),
        count(
            summary.not_exported_after_cancel(),
            "not exported because of the cancel",
        ),
    ]
    .into_iter()
    .flatten()
    .collect()
}

/// The photos of a published album that were left as they are.
fn left_alone(album: &PublishedAlbum) -> Vec<String> {
    let count = |number: usize, what: &str| (number > 0).then(|| format!("{number} {what}"));
    [
        count(album.up_to_date, "already up to date"),
        count(
            album.missing,
            "missing, for example on a drive that is not connected",
        ),
    ]
    .into_iter()
    .flatten()
    .collect()
}

/// The photos that failed, with the file name and the reason.
fn failures(summary: &BatchSummary) -> Vec<(String, String)> {
    summary
        .files
        .iter()
        .filter_map(|file| match &file.outcome {
            FileOutcome::Failed { reason } => {
                let name = file.source.file_name().unwrap_or(file.source.as_os_str());
                Some((name.to_string_lossy().into_owned(), reason.clone()))
            }
            _ => None,
        })
        .collect()
}

impl Render for BatchSummaryDialog {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = theme();
        let failures = failures(&self.summary);
        let list = (!failures.is_empty()).then(|| {
            div()
                .id("batch-failures")
                .test_id("batch-failures")
                .flex()
                .flex_col()
                .gap_1()
                .max_h(px(220.0))
                .overflow_y_scroll()
                .text_size(SMALL_FONT_SIZE)
                .children(failures.into_iter().map(|(name, reason)| {
                    div().child(div().child(SharedString::from(name))).child(
                        div()
                            .text_color(theme.error)
                            .child(SharedString::from(reason)),
                    )
                }))
        });
        div()
            .id("batch-summary")
            .role(Role::Dialog)
            .aria_label("Export result")
            .test_id("batch-summary")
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
            .child(headline(&self.summary))
            .children(
                (self.published.iter().flat_map(left_alone))
                    .chain(problems(&self.summary))
                    .map(|line| div().text_color(theme.muted).child(line)),
            )
            .children(list)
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
    use std::time::Duration;

    use rohditor_core::{ExportReport, OutputBitDepth};
    use rohditor_engine::batch_export::{FileReport, RecipeOrigin};
    use rohditor_engine::export_processor::Processor;

    use super::*;

    fn report(name: &str, outcome: FileOutcome) -> FileReport {
        FileReport {
            source: PathBuf::from("/photos").join(name),
            outcome,
        }
    }

    fn exported(destination: &str) -> FileOutcome {
        FileOutcome::Exported {
            destination: PathBuf::from(destination),
            report: ExportReport {
                width: 6,
                height: 4,
                bit_depth: OutputBitDepth::Eight,
                bytes_written: 1,
                metadata_embedded: true,
            },
            recipe: RecipeOrigin::Saved,
            edit_recipe: Default::default(),
            processor: Processor::Gpu,
            elapsed: Duration::ZERO,
            lut_warning: None,
            demosaic_warning: None,
        }
    }

    #[test]
    fn a_clean_batch_has_nothing_to_report_but_the_count() {
        let summary = BatchSummary {
            total: 2,
            files: vec![
                report("A.ARW", exported("/out/A.jpg")),
                report("B.ARW", exported("/out/B.jpg")),
            ],
            cancelled: false,
        };
        assert_eq!(headline(&summary), "Exported 2 of 2 photos");
        assert!(problems(&summary).is_empty());
        assert!(failures(&summary).is_empty());
    }

    #[test]
    fn what_a_publish_left_alone_is_counted() {
        let album = |up_to_date, missing| PublishedAlbum {
            name: "Norway".to_owned(),
            up_to_date,
            missing,
        };
        assert!(left_alone(&album(0, 0)).is_empty());
        assert_eq!(
            left_alone(&album(5, 1)),
            [
                "5 already up to date",
                "1 missing, for example on a drive that is not connected",
            ]
        );
    }

    #[test]
    fn failures_skips_and_a_cancel_are_counted_and_the_failures_explained() {
        let summary = BatchSummary {
            total: 5,
            files: vec![
                report("A.ARW", exported("/out/A.jpg")),
                report(
                    "B.ARW",
                    FileOutcome::SkippedExisting {
                        destination: PathBuf::from("/out/B.jpg"),
                    },
                ),
                report(
                    "C.ARW",
                    FileOutcome::Failed {
                        reason: "corrupt file".to_owned(),
                    },
                ),
                report("D.ARW", FileOutcome::Cancelled),
            ],
            cancelled: true,
        };
        // The interrupted photo and the one never started.
        assert_eq!(headline(&summary), "Cancelled: exported 1 of 5 photos");
        assert_eq!(
            problems(&summary),
            [
                "1 skipped because the file already exists",
                "1 failed",
                "2 not exported because of the cancel",
            ]
        );
        assert_eq!(
            failures(&summary),
            [("C.ARW".to_owned(), "corrupt file".to_owned())]
        );
    }
}
