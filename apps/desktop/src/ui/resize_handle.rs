//! Reusable drag-to-resize state and edge handle for docked panels.

use gpui::{CursorStyle, Div, Pixels, div, prelude::*, px};

use crate::theme::theme;

/// Which edge of a dock carries the resize handle.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ResizeSide {
    /// Right edge of a left-side dock (dragging right widens the panel).
    Right,
    /// Left edge of a right-side dock (dragging left widens the panel).
    #[cfg_attr(not(test), expect(dead_code))]
    Left,
}

#[derive(Clone, Copy, Debug)]
struct WidthDrag {
    start_x: Pixels,
    start_width: Pixels,
}

/// Resizable width state for a docked panel, clamped to configured bounds.
#[derive(Clone, Copy, Debug)]
pub struct PanelWidth {
    width: Pixels,
    default: Pixels,
    min: Pixels,
    max: Pixels,
    drag: Option<WidthDrag>,
}

impl PanelWidth {
    /// Create a panel width starting at `default` and clamped to `min..=max`.
    pub fn new(default: Pixels, min: Pixels, max: Pixels) -> Self {
        Self {
            width: default.clamp(min, max),
            default,
            min,
            max,
            drag: None,
        }
    }

    pub fn width(&self) -> Pixels {
        self.width
    }

    pub fn is_dragging(&self) -> bool {
        self.drag.is_some()
    }

    pub fn begin_drag(&mut self, x: Pixels) {
        self.drag = Some(WidthDrag {
            start_x: x,
            start_width: self.width,
        });
    }

    pub fn reset(&mut self) {
        self.drag = None;
        self.width = self.default.clamp(self.min, self.max);
    }

    /// Update the width during an active drag. Returns `true` when the width changed.
    pub fn drag_to(&mut self, x: Pixels, side: ResizeSide, max_available: Pixels) -> bool {
        let Some(drag) = self.drag else {
            return false;
        };
        let delta = match side {
            ResizeSide::Right => x - drag.start_x,
            ResizeSide::Left => drag.start_x - x,
        };
        let upper = self.max.min(max_available).max(self.min);
        let next = (drag.start_width + delta).clamp(self.min, upper);
        if next == self.width {
            return false;
        }
        self.width = next;
        true
    }

    /// End an active drag. Returns `true` if a drag was active.
    pub fn end_drag(&mut self) -> bool {
        self.drag.take().is_some()
    }
}

/// Width of the invisible hit strip along the panel border.
const HANDLE_WIDTH: Pixels = px(6.0);

/// An absolutely positioned resize handle along a dock's inner edge.
///
/// Callers attach `.on_mouse_down(...)` (and optionally `.test_id(...)`) to start dragging or
/// double-click to reset, and forward mouse move / up events on the root container to
/// [`PanelWidth::drag_to`] and [`PanelWidth::end_drag`].
pub fn resize_handle(side: ResizeSide, dragging: bool) -> Div {
    let theme = theme();
    let offset = HANDLE_WIDTH * -0.5;
    let base = div()
        .absolute()
        .top_0()
        .bottom_0()
        .w(HANDLE_WIDTH)
        .cursor(CursorStyle::ResizeLeftRight)
        .hover(move |style| style.bg(theme.accent.opacity(0.45)))
        .when(dragging, |handle| handle.bg(theme.accent.opacity(0.65)));
    match side {
        ResizeSide::Right => base.right(offset),
        ResizeSide::Left => base.left(offset),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn drags_and_clamps_for_both_sides() {
        let mut right = PanelWidth::new(px(400.0), px(280.0), px(700.0));
        right.begin_drag(px(400.0));
        assert!(right.is_dragging());
        assert!(right.drag_to(px(520.0), ResizeSide::Right, px(900.0)));
        assert_eq!(right.width(), px(520.0));
        // Respects max_available when narrower than max.
        assert!(right.drag_to(px(800.0), ResizeSide::Right, px(600.0)));
        assert_eq!(right.width(), px(600.0));
        // Respects min.
        assert!(right.drag_to(px(100.0), ResizeSide::Right, px(900.0)));
        assert_eq!(right.width(), px(280.0));
        assert!(right.end_drag());
        assert!(!right.is_dragging());
        assert!(!right.end_drag());

        let mut left = PanelWidth::new(px(300.0), px(200.0), px(500.0));
        left.begin_drag(px(1000.0));
        assert!(left.drag_to(px(900.0), ResizeSide::Left, px(900.0)));
        assert_eq!(left.width(), px(400.0));
        left.reset();
        assert_eq!(left.width(), px(300.0));
        assert!(!left.is_dragging());
    }
}
