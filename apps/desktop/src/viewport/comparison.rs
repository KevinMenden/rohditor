//! The marks of a before/after comparison over the photo: the split divider and the labels
//! that say which side is which.

use gpui::{Div, IntoElement, ParentElement, Styled, div, px, relative};
use rohditor_engine::view::{ComparisonMode, ComparisonView};

use crate::theme::{SMALL_FONT_SIZE, theme};
use crate::ui::test_id::TestId as _;

/// Distance of a label from the viewport's top and from its side or the divider.
const LABEL_INSET: f32 = 10.0;

/// The divider and labels of `comparison`, laid over the whole viewport. `None` when not
/// comparing. They take no input: the viewport handles the divider drag itself.
pub fn marks(comparison: ComparisonView) -> Option<Div> {
    let mode = comparison.mode()?;
    let layer = div().absolute().top_0().left_0().size_full();
    let marks = match mode {
        ComparisonMode::Before => layer.child(label("Before").left(px(LABEL_INSET))),
        ComparisonMode::Split => {
            let split = comparison.split();
            layer
                .child(divider(split))
                .child(
                    label("Before")
                        .right(relative(1.0 - split))
                        .mr(px(LABEL_INSET)),
                )
                .child(label("After").left(relative(split)).ml(px(LABEL_INSET)))
        }
        ComparisonMode::SideBySide => layer
            .child(label("Before").left(px(LABEL_INSET)))
            .child(label("After").left(relative(0.5)).ml(px(LABEL_INSET))),
    };
    Some(marks)
}

fn divider(split: f32) -> impl IntoElement {
    div()
        .absolute()
        .top_0()
        .h_full()
        .left(relative(split))
        .ml(px(-1.0))
        .w(px(2.0))
        .bg(theme().text.opacity(0.8))
        .test_id("comparison-divider")
}

fn label(text: &'static str) -> Div {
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
        .test_id(format!("comparison-label:{text}"))
}
