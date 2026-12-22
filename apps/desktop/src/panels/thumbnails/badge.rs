//! The pick flag, stars and color label along the bottom of a thumbnail. Under the pointer the
//! stars can be clicked.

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
    let resting = (!marks.is_unmarked()).then(|| {
        let stars = (marks.rating > 0)
            .then(|| filled_stars(marks.rating, THUMBNAIL_STARS).into_any_element());
        badge(marks, stars).test_id(format!("marks:{name}"))
    });
    if photo.missing {
        return cell.children(resting);
    }
    // Names are not unique in an album, paths are.
    let group = SharedString::from(format!("thumbnail-marks:{}", photo.path.display()));
    let clickable = star_row(name, photo.path, marks.rating, THUMBNAIL_STARS).into_any_element();
    // Both are laid out, as only the visibility can follow the pointer. An invisible element
    // gets no mouse events.
    cell.group(group.clone())
        .children(resting.map(|badge| badge.group_hover(group.clone(), |style| style.invisible())))
        .child(
            badge(marks, Some(clickable))
                .invisible()
                .group_hover(group, |style| style.visible()),
        )
}

/// The flag, `stars` and the label's swatch, in the thumbnail's lower left corner.
fn badge(marks: PhotoMarks, stars: Option<AnyElement>) -> Div {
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
        .absolute()
        .left(px(6.0))
        .bottom(px(6.0))
        .flex()
        .items_center()
        .gap(px(1.0))
        .px_1()
        // As high with stars as without.
        .h(THUMBNAIL_STARS.height)
        .rounded(RADIUS)
        .bg(theme.panel.opacity(0.8))
        .when_some(flag, |row, flag| {
            row.child(flag)
                .when(more, |row| row.child(div().w(px(2.0))))
        })
        .children(stars)
        .when_some(swatch, |row, swatch| {
            row.child(div().w(px(2.0))).child(swatch)
        })
}
