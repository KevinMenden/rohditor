//! What the overlays draw with: lines, rings and dots that show on any photo.

use gpui::{
    BorderStyle, Bounds, Hsla, PathBuilder, Pixels, Point, Window, black, point, px, quad, size,
    transparent_black, white,
};
use rohditor_engine::view::ImagePlacement;

use crate::theme::theme;

pub(super) const HANDLE_RADIUS: f32 = 5.0;

/// A position on the photo, 0 to 1, in the window.
pub(super) fn screen(photo: ImagePlacement, position: (f64, f64)) -> Point<Pixels> {
    let [x, y] = photo.to_screen(position).map(px);
    point(x, y)
}

/// A white line that shows on any photo.
pub(super) fn halo(points: &[Point<Pixels>], width: f32, window: &mut Window) {
    halo_in(points, width, white(), window);
}

/// As [`halo`], in `color`.
pub(super) fn halo_in(points: &[Point<Pixels>], width: f32, color: Hsla, window: &mut Window) {
    for (width, color) in [(width + 2.0, black().opacity(0.6)), (width, color)] {
        let mut path = PathBuilder::stroke(px(width));
        path.move_to(points[0]);
        for point in &points[1..] {
            path.line_to(*point);
        }
        if let Ok(path) = path.build() {
            window.paint_path(path, color);
        }
    }
}

pub(super) fn handle(center: Point<Pixels>, radius: f32, window: &mut Window) {
    dot(center, radius, theme().accent, black(), 1.0, window);
}

/// A circle that shows on any photo.
pub(super) fn ring(
    center: Point<Pixels>,
    radius: f32,
    color: Hsla,
    width: f32,
    window: &mut Window,
) {
    let clear = transparent_black();
    let dark = black().opacity(0.6);
    dot(center, radius + 1.0, clear, dark, width + 2.0, window);
    dot(center, radius, clear, color, width, window);
}

pub(super) fn dot(
    center: Point<Pixels>,
    radius: f32,
    fill: Hsla,
    edge: Hsla,
    edge_width: f32,
    window: &mut Window,
) {
    let diameter = px(radius * 2.0);
    window.paint_quad(quad(
        Bounds::centered_at(center, size(diameter, diameter)),
        px(radius),
        fill,
        px(edge_width),
        edge,
        BorderStyle::Solid,
    ));
}
