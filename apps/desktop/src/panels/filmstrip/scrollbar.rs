//! The horizontal scrollbar below the filmstrip's thumbnails.

use gpui::{
    App, DispatchPhase, Entity, HitboxBehavior, IntoElement, MouseButton, MouseDownEvent,
    MouseMoveEvent, MouseUpEvent, Orientation, Pixels, Role, canvas, div, prelude::*, px,
};

use super::{CELL_WIDTH, FilmstripPanel};
use crate::theme::{FILMSTRIP_SCROLLBAR_HEIGHT, theme};
use crate::ui::test_id::TestId as _;

const MIN_THUMB_WIDTH: Pixels = px(24.0);
const TRACK_HEIGHT: Pixels = px(4.0);
const TRACK_TOP: Pixels = px(4.0);

#[derive(Default)]
pub(super) struct Scrollbar {
    drag: Option<Drag>,
}

#[derive(Clone, Copy)]
struct Drag {
    /// The pointer's horizontal distance from the thumb's left edge when the drag started.
    grab_offset: Pixels,
}

impl Scrollbar {
    pub(super) fn is_dragging(&self) -> bool {
        self.drag.is_some()
    }

    pub(super) fn cancel(&mut self) {
        self.drag = None;
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct Geometry {
    track_width: Pixels,
    thumb_width: Pixels,
    thumb_left: Pixels,
    scrolled: Pixels,
    max_scroll: Pixels,
}

impl Geometry {
    /// The scroll offset represented by a thumb's left edge.
    fn scroll_at(self, thumb_left: Pixels) -> Pixels {
        let travel = self.track_width - self.thumb_width;
        if travel <= px(0.0) {
            return px(0.0);
        }
        (self.max_scroll * (thumb_left / travel)).clamp(px(0.0), self.max_scroll)
    }

    fn contains_thumb(self, x: Pixels) -> bool {
        x >= self.thumb_left && x < self.thumb_left + self.thumb_width
    }

    fn fraction(self) -> f32 {
        self.scrolled / self.max_scroll
    }
}

/// The scrollbar geometry for the panel's current library and laid-out row.
pub(super) fn current(panel: &FilmstripPanel, track_width: Pixels, cx: &App) -> Option<Geometry> {
    let count = panel.library.read(cx).len();
    geometry(
        track_width,
        panel.scroll.viewport_width(),
        CELL_WIDTH * count as f32,
        panel.scroll.scrolled(),
    )
}

fn geometry(
    track_width: Pixels,
    viewport_width: Pixels,
    content_width: Pixels,
    scrolled: Pixels,
) -> Option<Geometry> {
    if track_width <= px(0.0) || viewport_width <= px(0.0) {
        return None;
    }
    let max_scroll = (content_width - viewport_width).max(px(0.0));
    if max_scroll <= px(0.0) {
        return None;
    }
    let thumb_width = (track_width * (viewport_width / content_width))
        .max(MIN_THUMB_WIDTH)
        .min(track_width);
    let scrolled = scrolled.clamp(px(0.0), max_scroll);
    let thumb_left = (track_width - thumb_width) * (scrolled / max_scroll);
    Some(Geometry {
        track_width,
        thumb_width,
        thumb_left,
        scrolled,
        max_scroll,
    })
}

/// An empty lane when there is no overflow, so showing the scrollbar never reflows the photos.
pub(super) fn view(
    panel: Entity<FilmstripPanel>,
    geometry: Option<Geometry>,
    dragging: bool,
) -> impl IntoElement {
    let theme = theme();
    div()
        .id("filmstrip-scrollbar")
        .relative()
        .flex_none()
        .w_full()
        .h(FILMSTRIP_SCROLLBAR_HEIGHT)
        .when_some(geometry, |root, geometry| {
            let track = div()
                .absolute()
                .top(TRACK_TOP)
                .left_0()
                .right_0()
                .h(TRACK_HEIGHT)
                .rounded_full()
                .bg(theme.border);
            let thumb = div()
                .absolute()
                .top(TRACK_TOP)
                .left(geometry.thumb_left)
                .w(geometry.thumb_width)
                .h(TRACK_HEIGHT)
                .rounded_full()
                .bg(if dragging { theme.accent } else { theme.muted })
                .hover(move |style| style.bg(theme.accent))
                .test_id("filmstrip-scrollbar-thumb");
            root.role(Role::ScrollBar)
                .aria_label("Filmstrip scroll position")
                .aria_orientation(Orientation::Horizontal)
                .aria_numeric_value(f64::from(geometry.fraction() * 100.0))
                .aria_min_numeric_value(0.0)
                .aria_max_numeric_value(100.0)
                .cursor_pointer()
                .child(track)
                .child(thumb)
                .child(track_events(panel))
                .test_id("filmstrip-scrollbar")
        })
}

/// Pressing the thumb preserves the grab offset; pressing the track centres the thumb there.
/// Window-level move and up handlers keep the drag alive outside the track.
fn track_events(panel: Entity<FilmstripPanel>) -> impl IntoElement {
    canvas(
        |bounds, window, _| window.insert_hitbox(bounds, HitboxBehavior::Normal),
        move |bounds, hitbox, window, _| {
            let pressed = panel.clone();
            window.on_mouse_event(move |event: &MouseDownEvent, phase, window, cx| {
                if phase != DispatchPhase::Bubble
                    || event.button != MouseButton::Left
                    || !hitbox.is_hovered(window)
                {
                    return;
                }
                pressed.update(cx, |panel, cx| {
                    let Some(geometry) = current(panel, bounds.size.width, cx) else {
                        return;
                    };
                    let x = event.position.x - bounds.left();
                    let on_thumb = geometry.contains_thumb(x);
                    let grab_offset = if on_thumb {
                        x - geometry.thumb_left
                    } else {
                        geometry.thumb_width / 2.0
                    };
                    panel.scrollbar.drag = Some(Drag { grab_offset });
                    if !on_thumb {
                        panel.scroll.scroll_to(geometry.scroll_at(x - grab_offset));
                    }
                    cx.notify();
                });
            });

            let moved = panel.clone();
            window.on_mouse_event(move |event: &MouseMoveEvent, phase, _, cx| {
                if phase != DispatchPhase::Capture || moved.read(cx).scrollbar.drag.is_none() {
                    return;
                }
                moved.update(cx, |panel, cx| {
                    let Some(drag) = panel.scrollbar.drag else {
                        return;
                    };
                    let Some(geometry) = current(panel, bounds.size.width, cx) else {
                        panel.scrollbar.cancel();
                        cx.notify();
                        return;
                    };
                    let x = event.position.x - bounds.left();
                    panel
                        .scroll
                        .scroll_to(geometry.scroll_at(x - drag.grab_offset));
                    cx.notify();
                });
            });

            window.on_mouse_event(move |event: &MouseUpEvent, phase, _, cx| {
                if phase == DispatchPhase::Capture && event.button == MouseButton::Left {
                    panel.update(cx, |panel, cx| {
                        if panel.scrollbar.drag.take().is_some() {
                            cx.notify();
                        }
                    });
                }
            });
        },
    )
    .absolute()
    .top_0()
    .left_0()
    .size_full()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn no_scrollbar_without_overflow_or_layout() {
        assert_eq!(geometry(px(500.0), px(0.0), px(2000.0), px(0.0)), None);
        assert_eq!(geometry(px(0.0), px(500.0), px(2000.0), px(0.0)), None);
        assert_eq!(geometry(px(500.0), px(500.0), px(500.0), px(0.0)), None);
        assert_eq!(geometry(px(500.0), px(500.0), px(100.0), px(0.0)), None);
    }

    #[test]
    fn thumb_size_and_position_represent_the_visible_range() {
        let start =
            geometry(px(500.0), px(500.0), px(2000.0), px(0.0)).expect("overflowing geometry");
        assert_eq!(start.thumb_width, px(125.0));
        assert_eq!(start.thumb_left, px(0.0));
        assert_eq!(start.scroll_at(px(-20.0)), px(0.0));

        let end =
            geometry(px(500.0), px(500.0), px(2000.0), px(1500.0)).expect("overflowing geometry");
        assert_eq!(end.thumb_width, px(125.0));
        assert_eq!(end.thumb_left, px(375.0));
        assert_eq!(end.scroll_at(px(375.0)), px(1500.0));
        assert_eq!(end.scroll_at(px(900.0)), px(1500.0));
    }

    #[test]
    fn a_small_thumb_still_maps_the_whole_scroll_range() {
        let middle =
            geometry(px(200.0), px(200.0), px(10_000.0), px(4900.0)).expect("overflowing geometry");
        assert_eq!(middle.thumb_width, MIN_THUMB_WIDTH);
        assert_eq!(middle.thumb_left, px(88.0));
        assert_eq!(middle.scroll_at(px(88.0)), px(4900.0));
        assert_eq!(middle.scroll_at(px(-100.0)), px(0.0));
        assert_eq!(middle.scroll_at(px(1000.0)), px(9800.0));
    }
}
