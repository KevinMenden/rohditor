//! The AI masks (subject, sky): the buttons that start them live in `new.rs`; this is the row
//! that says how the request is going.

use gpui::{IntoElement, div, prelude::*};
use rohditor_edit::AiMaskKind;
use rohditor_engine::open_document::{AiMaskFailure, AiMaskStatus};

use super::MasksPanel;
use crate::actions::{CancelAiMask, NewAiMask};
use crate::assets::Icon;
use crate::theme::{SMALL_FONT_SIZE, theme};
use crate::ui::button::{icon_button, link};
use crate::ui::test_id::TestId as _;

/// What the row says, as one message.
pub(super) fn status_text(status: &AiMaskStatus) -> String {
    let what = |kind: AiMaskKind| kind.label().to_lowercase();
    match status {
        AiMaskStatus::Preparing(_) => "Preparing the photo…".to_owned(),
        AiMaskStatus::LoadingModel(kind) => format!("Loading the {} model…", what(*kind)),
        AiMaskStatus::Finding(kind) => format!("Finding the {}…", what(*kind)),
        AiMaskStatus::NotFound(kind) => format!("No {} found.", what(*kind)),
        AiMaskStatus::Failed { kind, reason, .. } => match reason {
            AiMaskFailure::ModelMissing { path } => {
                format!(
                    "The {} model is not installed. Expected at {path}",
                    what(*kind)
                )
            }
            AiMaskFailure::Limit(limit) => limit.to_string(),
            AiMaskFailure::Other(reason) => format!("Could not find the {}: {reason}", what(*kind)),
        },
    }
}

/// Whether "Try again" can help: a full recipe stays full.
fn can_retry(status: &AiMaskStatus) -> Option<AiMaskKind> {
    match status {
        AiMaskStatus::Failed {
            kind,
            reason: AiMaskFailure::ModelMissing { .. } | AiMaskFailure::Other(_),
            ..
        } => Some(*kind),
        _ => None,
    }
}

impl MasksPanel {
    /// The progress, failure or empty result of the last AI mask request.
    pub(super) fn ai_status(&self) -> Option<impl IntoElement + use<>> {
        let status = self.model.ai.as_ref()?;
        let theme = theme();
        let failed = matches!(status, AiMaskStatus::Failed { .. });
        let controls = if status.is_running() {
            div().child(link("ai-mask-cancel", "Cancel", CancelAiMask, true))
        } else {
            let session = self.session.clone();
            let dismiss = icon_button(
                "ai-mask-dismiss",
                Icon::Close,
                "Dismiss",
                true,
                move |_, _, cx| {
                    session.update(cx, |session, cx| session.dismiss_ai_mask_status(cx));
                },
            );
            let retry = can_retry(status)
                .map(|kind| link("ai-mask-retry", "Try again", NewAiMask(kind), true));
            div().flex().items_center().children(retry).child(dismiss)
        };
        Some(
            div()
                .test_id("ai-mask-status")
                .flex()
                .flex_none()
                .items_center()
                .justify_between()
                .gap_2()
                .px_3()
                .py_1()
                .bg(theme.element)
                .text_size(SMALL_FONT_SIZE)
                .text_color(if failed { theme.warning } else { theme.accent })
                .child(div().min_w_0().child(status_text(status)))
                .child(controls.flex_none()),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn model_missing_says_where_it_is_expected() {
        let status = AiMaskStatus::Failed {
            kind: AiMaskKind::Sky,
            target: rohditor_engine::open_document::AiMaskTarget::NewLayer,
            reason: AiMaskFailure::ModelMissing {
                path: "/data/skyseg/model.onnx".to_owned(),
            },
        };
        let text = status_text(&status);
        assert!(text.contains("sky model is not installed"), "{text}");
        assert!(text.contains("/data/skyseg/model.onnx"), "{text}");
        assert_eq!(can_retry(&status), Some(AiMaskKind::Sky));
    }

    #[test]
    fn progress_and_empty_results_name_the_kind() {
        assert_eq!(
            status_text(&AiMaskStatus::Finding(AiMaskKind::Subject)),
            "Finding the subject…"
        );
        assert_eq!(
            status_text(&AiMaskStatus::NotFound(AiMaskKind::Sky)),
            "No sky found."
        );
        assert_eq!(can_retry(&AiMaskStatus::NotFound(AiMaskKind::Sky)), None);
    }
}
