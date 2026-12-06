//! What the tree panels (the files and the albums) share: their keys and the
//! parts of a row.

use gpui::{App, Hsla, KeyBinding, Pixels, Stateful, actions, div, prelude::*, px};

use crate::assets::Icon;
use crate::ui::button::icon;
use crate::ui::keys::{Confirm, SelectNext, SelectPrevious};

actions!(
    tree,
    [
        /// Collapse the row, or go to its parent.
        Leave,
        /// Expand the row, or go to its first child.
        Enter,
        First,
        Last,
    ]
);

pub const ROW_HEIGHT: Pixels = px(24.0);

/// Bind the tree keys in a panel's key context.
pub fn bind_keys(context: &'static str, cx: &mut App) {
    let context = Some(context);
    cx.bind_keys([
        KeyBinding::new("down", SelectNext, context),
        KeyBinding::new("up", SelectPrevious, context),
        KeyBinding::new("left", Leave, context),
        KeyBinding::new("right", Enter, context),
        KeyBinding::new("home", First, context),
        KeyBinding::new("end", Last, context),
        KeyBinding::new("enter", Confirm, context),
    ]);
}

/// The left padding of a row `depth` levels in.
pub fn indent(depth: usize) -> Pixels {
    px(4.0 + depth as f32 * 14.0)
}

/// Opens and closes a row: a chevron for one that can, otherwise empty space,
/// so that names line up. The caller adds what a click does.
pub fn chevron(expanded: Option<bool>, color: Hsla) -> Stateful<gpui::Div> {
    let space = div().id("chevron").size(px(16.0)).flex_none();
    let Some(expanded) = expanded else {
        return space;
    };
    let glyph = if expanded {
        Icon::ChevronDown
    } else {
        Icon::ChevronRight
    };
    space.relative().child(icon(glyph, color))
}
