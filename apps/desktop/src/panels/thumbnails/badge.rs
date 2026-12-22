//! The pick flag, stars and color label along the bottom of a thumbnail. Under the pointer the
//! stars can be clicked. Two photos that are compared show the same marks next to their names.

use gpui::{AnyElement, Div, SharedString, Stateful, div, prelude::*, px, svg};
use rohditor_catalog::marks::{PhotoMarks, PickFlag};

use crate::assets::Icon;
use crate::library::ShownPhoto;
use crate::theme::{RADIUS, label_color, theme};
use crate::ui::star_rating::{THUMBNAIL_STARS, filled_stars, star_row};
use crate::ui::test_id::TestId as _;

/// Add to `cell` the badge of the photo's marks, if it has any, and the one with the clickable
/// stars that takes its place while the pointer is over the cell. A missing photo cannot be
/// rated, so it has only the former.
pub(super) fn with_badges(cell: Stateful<Div>, photo: &ShownPhoto<'_>) -> Stateful<Div> {
    let (name, marks) = (photo.name, photo.marks);
    let copy_badge = photo.copy.map(|copy| {
        div()
            .absolute()
            .left(px(6.0))
            .top(px(6.0))
            .px_1()
            .rounded(RADIUS)
            .bg(theme().panel.opacity(0.85))
            .text_size(px(10.0))
            .text_color(theme().text)
            .test_id(format!("copy-badge:{name}:{copy}"))
            .child(format!("Copy {copy}"))
    });
    let resting = (!marks.is_unmarked())
        .then(|| badge(marks, resting_stars(marks)).test_id(format!("marks:{name}")));
    if photo.missing {
        return cell.children(copy_badge).children(resting);
    }
    // Names are not unique in an album or with virtual copies; PhotoId display is.
    let group = SharedString::from(format!("thumbnail-marks:{}", photo.id));
    let clickable = star_row(name, &photo.id, marks.rating, THUMBNAIL_STARS).into_any_element();
    // Both are laid out, as only the visibility can follow the pointer. An invisible element
    // gets no mouse events.
    cell.group(group.clone())
        .children(copy_badge)
        .children(resting.map(|badge| badge.group_hover(group.clone(), |style| style.invisible())))
        .child(
            badge(marks, Some(clickable))
                .invisible()
                .group_hover(group, |style| style.visible()),
        )
}

/// The flag, filled stars and label of a photo in a row, if it has any.
pub fn marks_row(marks: PhotoMarks) -> Option<Div> {
    (!marks.is_unmarked()).then(|| row(marks, resting_stars(marks)))
}

fn resting_stars(marks: PhotoMarks) -> Option<AnyElement> {
    (marks.rating > 0).then(|| filled_stars(marks.rating, THUMBNAIL_STARS).into_any_element())
}

/// The marks, with `stars` for the rating, in the thumbnail's lower left corner.
fn badge(marks: PhotoMarks, stars: Option<AnyElement>) -> Div {
    row(marks, stars)
        .absolute()
        .left(px(6.0))
        .bottom(px(6.0))
        .px_1()
        // As high with stars as without.
        .h(THUMBNAIL_STARS.height)
        .rounded(RADIUS)
        .bg(theme().panel.opacity(0.8))
}

/// The flag, `stars` and the label's swatch.
fn row(marks: PhotoMarks, stars: Option<AnyElement>) -> Div {
    let theme = theme();
    let glyph = |icon: Icon| svg().path(icon.path()).size(px(9.0)).flex_none();
    let flag = match marks.flag {
        PickFlag::Unflagged => None,
        PickFlag::Picked => Some(glyph(Icon::Flag).text_color(theme.text)),
        PickFlag::Rejected => Some(glyph(Icon::Close).text_color(theme.text)),
    };
    let swatch = marks.label.map(|label| {
        div()
            .size(px(9.0))
            .flex_none()
            .rounded_full()
            .border_1()
            .border_color(theme.panel)
            .bg(label_color(label))
    });
    let more = stars.is_some() || marks.label.is_some();
    div()
        .flex()
        .items_center()
        .gap(px(1.0))
        .when_some(flag, |row, flag| {
            row.child(flag)
                .when(more, |row| row.child(div().w(px(2.0))))
        })
        .children(stars)
        .when_some(swatch, |row, swatch| {
            row.child(div().w(px(2.0))).child(swatch)
        })
}
