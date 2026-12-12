//! The rectangle of the Crop tool, with its handles, the straighten line or keystone guides,
//! and the grid.

use gpui::{
    App, BorderStyle, Bounds, ContentMask, Context, CursorStyle, Entity, MouseDownEvent,
    MouseMoveEvent, PathBuilder, Pixels, Point, Window, black, fill, outline, point, px, quad,
    size, white,
};
use rohditor_edit::NormalizedCropRect;
use rohditor_engine::tools::{CropHandle, CropToolSession, StraightenLine};
use rohditor_engine::view::ImagePlacement;

use super::overlay::{Overlay, pair};
use super::{Viewport, bounds_of};
use crate::session::Session;
use crate::theme::theme;

const HANDLE_RADIUS: Pixels = px(5.0);
const LINE: Pixels = px(1.0);
/// Cells of the grid shown while the straighten angle is dragged, along each side of the crop.
const STRAIGHTEN_GRID: usize = 8;

pub struct CropOverlay(pub Entity<Session>);

impl CropOverlay {
    fn handle_at(
        &self,
        position: Point<Pixels>,
        photo: ImagePlacement,
        cx: &App,
    ) -> Option<CropHandle> {
        let draft = self.0.read(cx).crop_draft()?.draft();
        CropHandle::at(photo, draft, pair(position))
    }
}

impl CropOverlay {
    fn line_tool(&self, cx: &App) -> bool {
        self.0
            .read(cx)
            .crop_draft()
            .is_some_and(|crop| crop.line_tool().is_some())
    }
}

impl Overlay for CropOverlay {
    fn paint(&self, photo: ImagePlacement, window: &mut Window, cx: &mut App) {
        let session = self.0.read(cx);
        let Some(crop_session) = session.crop_draft() else {
            return;
        };
        let draft = crop_session.draft();
        // Black outside the transformed photo: the crop can only go where it is not.
        if let Some(corners) = crop_session.transformed_photo_corners() {
            blacken_outside_photo(photo, corners, window);
        }
        let crop = crop_bounds(photo, draft);
        dim_outside(bounds_of(photo), crop, window);
        if session.straightening() {
            grid(crop, STRAIGHTEN_GRID, window);
        } else {
            grid(crop, 3, window);
        }
        for line in [crop_session.guide(), crop_session.line()]
            .into_iter()
            .flatten()
        {
            straighten_line(photo, line, window);
        }
        let accent = theme().accent;
        window.paint_quad(outline(crop, accent, BorderStyle::Solid));
        for handle in CropHandle::OUTLINE {
            let Some(position) = handle.position(draft) else {
                continue;
            };
            let [x, y] = photo.to_screen(position).map(px);
            let dot =
                Bounds::centered_at(point(x, y), size(HANDLE_RADIUS * 2.0, HANDLE_RADIUS * 2.0));
            window.paint_quad(quad(
                dot,
                HANDLE_RADIUS,
                accent,
                LINE,
                black(),
                BorderStyle::Solid,
            ));
        }
    }

    fn press(
        &mut self,
        event: &MouseDownEvent,
        photo: ImagePlacement,
        _: &mut Window,
        cx: &mut Context<Viewport>,
    ) -> bool {
        if self.line_tool(cx) {
            let position = photo.to_image(pair(event.position));
            self.0.update(cx, |session, cx| {
                session.edit_crop(|crop| crop.begin_line(position), cx);
            });
            return true;
        }
        let Some(handle) = self.handle_at(event.position, photo, cx) else {
            return false;
        };
        // A double click inside the crop returns to fit, as everywhere.
        if handle == CropHandle::Move && event.click_count == 2 {
            return false;
        }
        let position = photo.to_image(pair(event.position));
        self.0.update(cx, |session, cx| {
            session.edit_crop(|crop| crop.begin_drag(handle, position), cx);
        });
        true
    }

    fn drag(
        &mut self,
        moves: &[MouseMoveEvent],
        photo: ImagePlacement,
        _: &mut Window,
        cx: &mut Context<Viewport>,
    ) {
        let Some(last) = moves.last() else {
            return;
        };
        let position = photo.to_image(pair(last.position));
        self.0.update(cx, |session, cx| {
            session.edit_crop(
                |crop| {
                    if crop.line().is_some() {
                        crop.line_to(position);
                    } else {
                        crop.drag_to(position);
                    }
                },
                cx,
            );
        });
    }

    fn release(&mut self, _: &mut Window, cx: &mut Context<Viewport>) {
        self.0.update(cx, |session, cx| {
            if session
                .crop_draft()
                .and_then(CropToolSession::line)
                .is_some()
            {
                session.finish_line(cx);
            } else {
                session.edit_crop(|crop| crop.finish_drag(), cx);
            }
        });
    }

    fn cursor(
        &self,
        position: Point<Pixels>,
        photo: ImagePlacement,
        cx: &App,
    ) -> Option<CursorStyle> {
        if self.line_tool(cx) {
            return Some(CursorStyle::Crosshair);
        }
        self.handle_at(position, photo, cx).map(cursor_for)
    }
}

const fn cursor_for(handle: CropHandle) -> CursorStyle {
    match handle {
        CropHandle::NorthWest | CropHandle::SouthEast => CursorStyle::ResizeUpLeftDownRight,
        CropHandle::NorthEast | CropHandle::SouthWest => CursorStyle::ResizeUpRightDownLeft,
        CropHandle::North | CropHandle::South => CursorStyle::ResizeUpDown,
        CropHandle::East | CropHandle::West => CursorStyle::ResizeLeftRight,
        CropHandle::Move => CursorStyle::OpenHand,
    }
}

fn crop_bounds(photo: ImagePlacement, crop: NormalizedCropRect) -> Bounds<Pixels> {
    let corner = |x, y| {
        let [x, y] = photo.to_screen((x, y)).map(px);
        point(x, y)
    };
    Bounds::from_corners(corner(crop.left, crop.top), corner(crop.right, crop.bottom))
}

/// Darken what the crop cuts off.
fn dim_outside(photo: Bounds<Pixels>, crop: Bounds<Pixels>, window: &mut Window) {
    let sides = [
        (photo.origin, point(photo.right(), crop.top())),
        (point(photo.left(), crop.bottom()), photo.bottom_right()),
        (
            point(photo.left(), crop.top()),
            point(crop.left(), crop.bottom()),
        ),
        (
            point(crop.right(), crop.top()),
            point(photo.right(), crop.bottom()),
        ),
    ];
    for (from, to) in sides {
        window.paint_quad(fill(Bounds::from_corners(from, to), black().opacity(0.6)));
    }
}

/// Black where the canvas shows no photo: outside each edge of the straightened or keystoned
/// photo, within the canvas.
fn blacken_outside_photo(photo: ImagePlacement, corners: [(f64, f64); 4], window: &mut Window) {
    let screen = |(x, y): (f64, f64)| photo.to_screen((x, y));
    let canvas = bounds_of(photo);
    // Far enough to cover the canvas from any edge.
    let reach = (canvas.size.width + canvas.size.height).as_f32() * 2.0;
    window.with_content_mask(Some(ContentMask { bounds: canvas }), |window| {
        for index in 0..4 {
            let [x0, y0] = screen(corners[index]);
            let [x1, y1] = screen(corners[(index + 1) % 4]);
            let length = (x1 - x0).hypot(y1 - y0).max(1.0);
            let (dx, dy) = ((x1 - x0) / length * reach, (y1 - y0) / length * reach);
            // The corners go clockwise on screen, so outside is to the left of each edge.
            let (ox, oy) = (dy, -dx);
            let mut path = PathBuilder::fill();
            path.move_to(point(px(x0 - dx), px(y0 - dy)));
            for (x, y) in [
                (x1 + dx, y1 + dy),
                (x1 + dx + ox, y1 + dy + oy),
                (x0 - dx + ox, y0 - dy + oy),
            ] {
                path.line_to(point(px(x), px(y)));
            }
            path.close();
            if let Ok(path) = path.build() {
                window.paint_path(path, black());
            }
        }
    });
}

/// A straighten line or keystone guide, drawn or being drawn.
fn straighten_line(photo: ImagePlacement, line: StraightenLine, window: &mut Window) {
    let screen = |(x, y): (f64, f64)| {
        let [x, y] = photo.to_screen((x, y)).map(px);
        point(x, y)
    };
    let mut path = PathBuilder::stroke(px(2.0));
    path.move_to(screen(line.from));
    path.line_to(screen(line.to));
    if let Ok(path) = path.build() {
        window.paint_path(path, theme().accent);
    }
}

/// Lines dividing the crop into `cells` × `cells`: thirds normally, a finer grid while
/// straightening.
fn grid(crop: Bounds<Pixels>, cells: usize, window: &mut Window) {
    for step in 1..cells {
        let share = step as f32 / cells as f32;
        let column = point(crop.left() + crop.size.width * share, crop.top());
        let row = point(crop.left(), crop.top() + crop.size.height * share);
        for line in [
            Bounds::new(column, size(LINE, crop.size.height)),
            Bounds::new(row, size(crop.size.width, LINE)),
        ] {
            window.paint_quad(fill(line, white().opacity(0.35)));
        }
    }
}
