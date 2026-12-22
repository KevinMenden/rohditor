//! The marks of a before/after comparison over the photo: the split divider, the line between
//! side-by-side images and the labels that say which side is which. Two photos that are compared
//! are labelled with their names and library marks, and the active one is outlined.

use gpui::{Div, IntoElement, ParentElement, Styled, div, px, relative};
use rohditor_catalog::PhotoId;
use rohditor_catalog::marks::PhotoMarks;
use rohditor_engine::open_document::{BeforeBaseline, OpenDocument};
use rohditor_engine::view::{ComparisonMode, ComparisonView, PhotoSide};

use crate::panels::thumbnails::marks_row;
use crate::theme::{SMALL_FONT_SIZE, theme};
use crate::ui::test_id::TestId as _;

/// Distance of a label from the viewport's edges and from the divider.
const LABEL_INSET: f32 = 10.0;

/// The divider and labels of `comparison`, laid over the whole viewport. `None` when not
/// comparing. They take no input: the viewport handles the divider drag itself.
pub fn marks(comparison: ComparisonView, baseline: Option<BeforeBaseline>) -> Option<Div> {
    let mode = comparison.mode()?;
    let layer = div().absolute().top_0().left_0().size_full();
    let before = before_label(baseline);
    let marks = match mode {
        ComparisonMode::Before => layer.child(before.left(px(LABEL_INSET))),
        ComparisonMode::Split => {
            let split = comparison.split();
            layer
                .child(divider(split, false))
                .child(before.right(relative(1.0 - split)).mr(px(LABEL_INSET)))
                .child(
                    label("After".to_owned(), "After")
                        .left(relative(split))
                        .ml(px(LABEL_INSET)),
                )
        }
        ComparisonMode::SplitTopBottom => {
            let split = comparison.split();
            layer
                .child(divider(split, true))
                .child(before.left(px(LABEL_INSET)))
                .child(
                    label("After".to_owned(), "After")
                        .left(px(LABEL_INSET))
                        .top(relative(split))
                        .mt(px(LABEL_INSET)),
                )
        }
        ComparisonMode::SideBySide => layer
            .child(separator())
            .child(before.left(px(LABEL_INSET)))
            .child(
                label("After".to_owned(), "After")
                    .left(relative(0.5))
                    .ml(px(LABEL_INSET)),
            ),
    };
    Some(marks)
}

fn display_name(photo: &OpenDocument) -> String {
    let base = photo.file_name();
    match photo.photo_id().copy_label() {
        Some(copy_label) => format!("{base} ({copy_label})"),
        None => base,
    }
}

/// The names of the two photos compared, laid over the whole viewport: the candidate's, which is
/// shown once it is `ready`, and the open photo's, each with its rating, label and flag. The
/// `active` side is outlined.
pub fn photo_marks(
    candidate: &OpenDocument,
    ready: bool,
    open: &OpenDocument,
    active: PhotoSide,
    marks_of: impl Fn(&PhotoId) -> PhotoMarks,
) -> Div {
    let named = |text: String, photo: &OpenDocument, side: &'static str| {
        label(text, side)
            .flex()
            .items_center()
            .gap_2()
            .children(marks_row(marks_of(&photo.photo_id())))
    };
    let name = display_name(candidate);
    let text = if candidate.error.is_some() {
        format!("{name} · could not be opened")
    } else if ready {
        name
    } else {
        format!("{name} · opening…")
    };
    div()
        .absolute()
        .top_0()
        .left_0()
        .size_full()
        .child(separator())
        .child(active_outline(active))
        .child(named(text, candidate, "Candidate").left(px(LABEL_INSET)))
        .child(
            named(display_name(open), open, "Open")
                .left(relative(0.5))
                .ml(px(LABEL_INSET)),
        )
}

/// The outline of the active one of two photos, around its half of the viewport.
fn active_outline(active: PhotoSide) -> impl IntoElement {
    let (side, left) = match active {
        PhotoSide::Candidate => ("Candidate", 0.0),
        PhotoSide::Open => ("Open", 0.5),
    };
    div()
        .absolute()
        .top_0()
        .left(relative(left))
        .w(relative(0.5))
        .h_full()
        .border_1()
        .border_color(theme().accent)
        .test_id(format!("comparison-active:{side}"))
}

/// "Before", and what the before is while that is known.
fn before_label(baseline: Option<BeforeBaseline>) -> Div {
    let text = match baseline {
        Some(BeforeBaseline::Default) => "Before · default".to_owned(),
        Some(BeforeBaseline::AtOpen) => "Before · as opened".to_owned(),
        None => "Before".to_owned(),
    };
    label(text, "Before")
}

/// The split's divider: a 2 px line across the viewport at `split`, upright or `horizontal`.
fn divider(split: f32, horizontal: bool) -> Div {
    let line = div()
        .absolute()
        .bg(theme().text.opacity(0.8))
        .test_id("comparison-divider");
    if horizontal {
        line.left_0()
            .w_full()
            .top(relative(split))
            .mt(px(-1.0))
            .h(px(2.0))
    } else {
        line.top_0()
            .h_full()
            .left(relative(split))
            .ml(px(-1.0))
            .w(px(2.0))
    }
}

/// The line between the two images of a side-by-side comparison. Unlike the divider it can't
/// be dragged.
fn separator() -> impl IntoElement {
    div()
        .absolute()
        .top_0()
        .h_full()
        .left(relative(0.5))
        .ml(px(-0.5))
        .w(px(1.0))
        .bg(theme().text.opacity(0.4))
        .test_id("comparison-separator")
}

/// A label showing `text`, found in tests as `comparison-label:{side}`.
fn label(text: String, side: &'static str) -> Div {
    let theme = theme();
    div()
        .absolute()
        .top(px(LABEL_INSET))
        .px_2()
        .py_0p5()
        .rounded_sm()
        .bg(theme.editor.opacity(0.75))
        .text_color(theme.text)
        .text_size(SMALL_FONT_SIZE)
        .child(text)
        .test_id(format!("comparison-label:{side}"))
}
