//! The thumbnail size: a small track in the header to click or drag on.

use gpui::{
    Bounds, DispatchPhase, Entity, HitboxBehavior, IntoElement, MouseButton, MouseDownEvent,
    MouseMoveEvent, MouseUpEvent, Pixels, Point, canvas, div, prelude::*, px, relative,
};

use super::{GalleryPanel, MAX_CELL, MIN_CELL};
use crate::theme::theme;
use crate::ui::test_id::TestId as _;
use crate::ui::tooltip::tooltip;

const WIDTH: Pixels = px(96.0);
const KNOB: Pixels = px(10.0);

/// The slider, with its knob `fraction` of the way from the smallest size to the largest.
pub(super) fn size_slider(panel: Entity<GalleryPanel>, fraction: f32) -> impl IntoElement {
    let theme = theme();
    let knob = div()
        .absolute()
        .top(px(3.0))
        .left(relative(fraction))
        .ml(-KNOB / 2.0)
        .size(KNOB)
        .rounded_full()
        .bg(theme.accent);
    div()
        .id("thumbnail-size")
        .relative()
        .flex_none()
        .w(WIDTH)
        .h(px(16.0))
        .mx(KNOB / 2.0)
        .cursor_pointer()
        .child(
            div()
                .absolute()
                .top(px(7.0))
                .w_full()
                .h(px(2.0))
                .rounded_full()
                .bg(theme.border),
        )
        .child(knob)
        .child(track_events(panel))
        .tooltip(tooltip("Thumbnail size", None))
        .test_id("thumbnail-size")
}

/// Sets the size where the track is pressed, and follows a drag from there anywhere.
fn track_events(panel: Entity<GalleryPanel>) -> impl IntoElement {
    canvas(
        |bounds, window, _| window.insert_hitbox(bounds, HitboxBehavior::Normal),
        move |bounds, hitbox, window, _| {
            let pressed = panel.clone();
            window.on_mouse_event(move |event: &MouseDownEvent, phase, window, cx| {
                if phase == DispatchPhase::Bubble
                    && event.button == MouseButton::Left
                    && hitbox.is_hovered(window)
                {
                    pressed.update(cx, |panel, cx| {
                        panel.sizing = true;
                        panel.set_cell(size_at(event.position, bounds), cx);
                    });
                }
            });
            let moved = panel.clone();
            window.on_mouse_event(move |event: &MouseMoveEvent, phase, _, cx| {
                if phase == DispatchPhase::Capture && moved.read(cx).sizing {
                    moved.update(cx, |panel, cx| {
                        panel.set_cell(size_at(event.position, bounds), cx);
                    });
                }
            });
            window.on_mouse_event(move |event: &MouseUpEvent, phase, _, cx| {
                if phase == DispatchPhase::Capture && event.button == MouseButton::Left {
                    panel.update(cx, |panel, _| panel.sizing = false);
                }
            });
        },
    )
    .absolute()
    .top_0()
    .left_0()
    .size_full()
}

/// The size the track stands for at `position`.
fn size_at(position: Point<Pixels>, track: Bounds<Pixels>) -> Pixels {
    let fraction = ((position.x - track.left()) / track.size.width).clamp(0.0, 1.0);
    MIN_CELL + (MAX_CELL - MIN_CELL) * fraction
}
