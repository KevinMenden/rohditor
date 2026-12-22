//! A photo's rating as a row of stars, which a click sets. Used by the thumbnails and by the
//! editor's status bar.

use gpui::{Div, MouseButton, Pixels, Role, SharedString, Stateful, div, prelude::*, px, svg};
use rohditor_sidecar::marks::MAX_RATING;

use crate::actions::{Command, RatePhoto, RatePhotos};
use crate::assets::Icon;
use crate::theme::{RADIUS, theme};
use crate::ui::test_id::TestId as _;
use crate::ui::tooltip::tooltip;

/// How large a row of stars is.
#[derive(Clone, Copy)]
pub struct StarSize {
    pub glyph: Pixels,
    /// From one star to the next. Each star takes clicks over all of it, so there are no gaps.
    pub pitch: Pixels,
    pub height: Pixels,
    /// Whether the stars are tab stops and say their command and key in a tooltip. Not on the
    /// thumbnails, where five more stops each would be too many.
    pub keyboard: bool,
}

pub const THUMBNAIL_STARS: StarSize = StarSize {
    glyph: px(9.0),
    pitch: px(11.0),
    height: px(15.0),
    keyboard: false,
};

pub const EDITOR_STARS: StarSize = StarSize {
    glyph: px(12.0),
    pitch: px(16.0),
    height: px(20.0),
    keyboard: true,
};

/// The clickable stars of `photo`, the first `rating` of them filled. `prefix` sets their test
/// ids apart from those of other rows.
pub fn star_row(
    prefix: &str,
    photo: &rohditor_sidecar::PhotoId,
    rating: u8,
    size: StarSize,
) -> Div {
    row((1..=MAX_RATING).map(|star| clickable_star(prefix, photo, star, rating, size)))
}

/// Only the `rating` filled stars, placed as in [`star_row`], and nothing to click.
pub fn filled_stars(rating: u8, size: StarSize) -> Div {
    let accent = theme().accent;
    row((0..rating).map(|_| star_box(size).child(glyph(size).text_color(accent))))
}

fn row(stars: impl IntoIterator<Item = impl IntoElement>) -> Div {
    div().flex().flex_none().items_center().children(stars)
}

fn star_box(size: StarSize) -> Div {
    div()
        .w(size.pitch)
        .h(size.height)
        .flex()
        .flex_none()
        .items_center()
        .justify_center()
}

fn glyph(size: StarSize) -> gpui::Svg {
    svg().path(Icon::Star.path()).size(size.glyph).flex_none()
}

fn clickable_star(
    prefix: &str,
    photo: &rohditor_sidecar::PhotoId,
    star: u8,
    rating: u8,
    size: StarSize,
) -> Stateful<Div> {
    /// The group of one star, by which its glyph lights up under the pointer.
    const GROUP: &str = "star";
    let theme = theme();
    let label = if star == 1 {
        "1 star".to_owned()
    } else {
        format!("{star} stars")
    };
    // Under the pointer a filled star only dims, so that it still reads as filled.
    let (color, hovered) = if star <= rating {
        (theme.accent, theme.accent.opacity(0.65))
    } else {
        (theme.faint, theme.text)
    };
    let action = RatePhoto {
        photo: photo.clone(),
        rating: rating_after_click(rating, star),
    };
    let button = star_box(size)
        .id(SharedString::from(format!("star:{star}")))
        .role(Role::Button)
        .aria_label(label)
        .group(GROUP)
        .cursor_pointer()
        .on_mouse_down(MouseButton::Left, |_, window, cx| {
            window.prevent_default();
            // The thumbnail under the star must not be selected, dragged or opened.
            cx.stop_propagation();
        })
        .on_click(move |_, window, cx| {
            cx.stop_propagation();
            window.dispatch_action(Box::new(action.clone()), cx);
        })
        .child(
            glyph(size)
                .text_color(color)
                .group_hover(GROUP, move |style| style.text_color(hovered)),
        )
        .test_id(format!("star:{prefix}:{star}"));
    if !size.keyboard {
        return button;
    }
    let command = Command::of(&RatePhotos(star));
    let key = command.key_label().map(SharedString::from);
    button
        .tooltip(tooltip(command.title(), key))
        .tab_index(0)
        .rounded(RADIUS)
        .border_1()
        .border_color(gpui::transparent_black())
        .focus_visible(move |style| style.border_color(theme.accent))
}

/// The rating a click on `star` gives a photo rated `rating`: clicking the current rating again
/// takes it away.
fn rating_after_click(rating: u8, star: u8) -> u8 {
    if star == rating { 0 } else { star }
}

#[cfg(test)]
mod tests {
    use super::rating_after_click;

    #[test]
    fn clicking_the_current_rating_again_takes_it_away() {
        assert_eq!(rating_after_click(0, 3), 3);
        assert_eq!(rating_after_click(3, 5), 5);
        assert_eq!(rating_after_click(5, 2), 2);
        assert_eq!(rating_after_click(5, 5), 0);
    }
}
