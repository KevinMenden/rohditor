//! The AI masks (subject, sky): the buttons that start them live in `new.rs`; this is the row
//! that says how the request is going. Object selection says it in the row of the tool's mode
//! instead, with [`object_hint`].

use gpui::{IntoElement, div, prelude::*};
use rohditor_edit::AiMaskKind;
use rohditor_engine::models::{ModelDownload, ModelRole};
use rohditor_engine::open_document::{AiMaskFailure, AiMaskStatus, ObjectSelectionStatus};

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
                if ModelDownload::for_role(ModelRole::for_ai_mask(*kind)).is_some() {
                    format!(
                        "The {} model is not installed. Download it in Settings, Neural Models.",
                        what(*kind)
                    )
                } else {
                    format!(
                        "The {} model is not installed. Expected at {path}",
                        what(*kind)
                    )
                }
            }
            AiMaskFailure::Limit(limit) => limit.to_string(),
            AiMaskFailure::Other(reason) => format!("Could not find the {}: {reason}", what(*kind)),
        },
    }
}

/// What the row of object selection says.
pub(super) fn object_hint(status: Option<&ObjectSelectionStatus>) -> String {
    let Some(status) = status else {
        return "Preparing the photo…".to_owned();
    };
    match status {
        ObjectSelectionStatus::Preparing => "Preparing the photo…".to_owned(),
        ObjectSelectionStatus::LoadingModel => "Loading the object selection model…".to_owned(),
        ObjectSelectionStatus::Analyzing => "Analyzing the photo…".to_owned(),
        ObjectSelectionStatus::Ready { clicks: 0 } => {
            "Click the object to select it. Alt-click leaves a part out.".to_owned()
        }
        ObjectSelectionStatus::Ready { .. } => {
            "Click to add to the selection, Alt-click to leave a part out.".to_owned()
        }
        ObjectSelectionStatus::Selecting => "Selecting…".to_owned(),
        ObjectSelectionStatus::NothingFound => {
            "Nothing was selected there. Try another spot on the object.".to_owned()
        }
        ObjectSelectionStatus::Failed(reason) => match reason {
            AiMaskFailure::ModelMissing { path } => format!(
                "No object selection model is installed. Add a SAM 2.1 model in Settings \
                 (models folder: {path})"
            ),
            AiMaskFailure::Limit(limit) => limit.to_string(),
            AiMaskFailure::Other(reason) => format!("Could not select the object: {reason}"),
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
    fn model_missing_points_to_the_download_or_the_expected_path() {
        let missing = |kind, path: &str| AiMaskStatus::Failed {
            kind,
            target: rohditor_engine::open_document::AiMaskTarget::NewLayer,
            reason: AiMaskFailure::ModelMissing {
                path: path.to_owned(),
            },
        };
        for (kind, path, what) in [
            (AiMaskKind::Sky, "/data/skyseg/model.onnx", "sky"),
            (
                AiMaskKind::Subject,
                "/data/birefnet-lite/model.onnx",
                "subject",
            ),
        ] {
            let status = missing(kind, path);
            let text = status_text(&status);
            assert!(
                text.contains(&format!("{what} model is not installed")),
                "{text}"
            );
            assert!(text.contains("Download it in Settings"), "{text}");
            assert_eq!(can_retry(&status), Some(kind));
        }

        // Object selection has no download, so the message names where the model goes.
        let object = missing(AiMaskKind::Object, "/data/models/sam");
        let text = status_text(&object);
        assert!(text.contains("/data/models/sam"), "{text}");
    }

    #[test]
    fn object_selection_says_what_a_click_does_and_where_a_model_goes() {
        let hint = |status| object_hint(Some(&status));
        assert!(hint(ObjectSelectionStatus::Ready { clicks: 0 }).starts_with("Click the object"));
        assert!(hint(ObjectSelectionStatus::Ready { clicks: 2 }).starts_with("Click to add"));
        let missing = hint(ObjectSelectionStatus::Failed(AiMaskFailure::ModelMissing {
            path: "/data/models".to_owned(),
        }));
        assert!(missing.contains("No object selection model"), "{missing}");
        assert!(missing.contains("/data/models"), "{missing}");
        assert_eq!(object_hint(None), "Preparing the photo…");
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
