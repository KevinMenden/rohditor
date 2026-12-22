//! The retouch spots: a ring around every target, the source of the selected one with a line to
//! it, and the brush at the pointer.

use gpui::{
    App, Context, CursorStyle, Entity, Hsla, Modifiers, MouseDownEvent, MouseMoveEvent, Pixels,
    Point, Window, point, px, white,
};
use rohditor_edit::RetouchSpot;
use rohditor_engine::tools::{BrushKeySteps, RetouchHandle, SpotOutline, ToolView};
use rohditor_engine::view::ImagePlacement;

use super::draw::{halo, halo_in, ring, screen};
use super::overlay::{Overlay, WheelSteps, pair};
use super::{Viewport, bounds_of};
use crate::session::Session;
use crate::theme::theme;

/// Segments of the half circle at an end of a stroke.
const CAP_SEGMENTS: u8 = 16;

pub struct RetouchOverlay {
    session: Entity<Session>,
    wheel: WheelSteps,
}

impl RetouchOverlay {
    pub fn new(session: Entity<Session>) -> Self {
        Self {
            session,
            wheel: WheelSteps::default(),
        }
    }

    fn view(&self, photo: ImagePlacement, cx: &App) -> Option<ToolView> {
        let session = self.session.read(cx);
        session.retouch()?;
        Some(ToolView::new(
            session.tool_geometry()?,
            f64::from(photo.size[0]),
        ))
    }

    fn handle_at(
        &self,
        position: Point<Pixels>,
        photo: ImagePlacement,
        cx: &App,
    ) -> Option<RetouchHandle> {
        let view = self.view(photo, cx)?;
        let session = self.session.read(cx);
        let recipe = session.document()?.edits.recipe();
        let position = photo.to_image(pair(position));
        session.retouch()?.hit_test(recipe, &view, position)
    }

    /// The next spot at the pointer: a ring at its edge, and one where its feather starts.
    fn paint_brush(&self, photo: ImagePlacement, view: &ToolView, window: &mut Window, cx: &App) {
        let pointer = window.mouse_position();
        let over = photo.contains(pair(pointer)) && window.content_mask().bounds.contains(&pointer);
        let Some(retouch) = self.session.read(cx).retouch() else {
            return;
        };
        if !over || retouch.is_dragging() || self.handle_at(pointer, photo, cx).is_some() {
            return;
        }
        let settings = retouch.settings();
        let radius = view.units_to_screen(f64::from(settings.radius)) as f32;
        ring(pointer, radius, white(), 1.5, window);
        let inner = radius * (1.0 - settings.feather);
        // Less than a pixel would only blur the other one.
        if inner >= 1.0 && settings.feather > 0.0 {
            ring(pointer, inner, white().opacity(0.7), 1.0, window);
        }
    }
}

impl Overlay for RetouchOverlay {
    fn paint(&self, photo: ImagePlacement, window: &mut Window, cx: &mut App) {
        let Some(view) = self.view(photo, cx) else {
            return;
        };
        let session = self.session.read(cx);
        let (Some(retouch), Some(document)) = (session.retouch(), session.document()) else {
            return;
        };
        let hovered = (!retouch.is_dragging())
            .then(|| self.handle_at(window.mouse_position(), photo, cx))
            .flatten()
            .map(RetouchHandle::spot);
        let accent = theme().accent;
        let spots = &document.edits.recipe().retouch.spots;
        for (index, spot) in spots.iter().enumerate() {
            if retouch.selected() != Some(index) {
                let color = if hovered == Some(index) {
                    accent
                } else {
                    white().opacity(0.75)
                };
                Shown::of(spot, photo, &view).paint_target(color, 1.0, window);
            }
        }
        for spot in document.spots_being_placed().chain(&retouch.drawn()) {
            Shown::of(spot, photo, &view).paint_target(white(), 1.5, window);
        }
        // On top of the others.
        if let Some(spot) = retouch.selected().and_then(|index| spots.get(index)) {
            let shown = Shown::of(spot, photo, &view);
            shown.paint_link(window);
            shown.paint_source(white(), window);
            shown.paint_target(accent, 1.5, window);
        }
        self.paint_brush(photo, &view, window, cx);
    }

    fn press(
        &mut self,
        event: &MouseDownEvent,
        photo: ImagePlacement,
        _: &mut Window,
        cx: &mut Context<Viewport>,
    ) -> bool {
        let Some(view) = self.view(photo, cx) else {
            return false;
        };
        let grabs = self.handle_at(event.position, photo, cx).is_some();
        if !grabs && !bounds_of(photo).contains(&event.position) {
            return false;
        }
        // The second click of a double click places no second spot.
        if grabs || event.click_count == 1 {
            let position = photo.to_image(pair(event.position));
            self.session.update(cx, |session, cx| {
                session.press_retouch(position, &view, cx);
            });
        }
        true
    }

    fn drag(
        &mut self,
        moves: &[MouseMoveEvent],
        photo: ImagePlacement,
        _: &mut Window,
        cx: &mut Context<Viewport>,
    ) {
        if let Some(view) = self.view(photo, cx) {
            let positions = moves.iter().map(|event| pair(event.position));
            let positions = positions.map(|position| photo.to_image(position));
            self.session.update(cx, |session, cx| {
                session.drag_retouch(positions, &view, cx);
            });
        }
    }

    fn release(&mut self, _: &mut Window, cx: &mut Context<Viewport>) {
        self.session.update(cx, Session::release_retouch);
    }

    /// The secondary key (Ctrl, or Cmd on macOS) and the wheel change the brush size.
    fn scroll(
        &mut self,
        lines: f32,
        modifiers: Modifiers,
        photo: ImagePlacement,
        cx: &mut Context<Viewport>,
    ) -> bool {
        if !modifiers.secondary(cx) || self.view(photo, cx).is_none() {
            self.wheel.reset();
            return false;
        }
        let steps = BrushKeySteps {
            size: self.wheel.turn(lines),
            feather: 0,
        };
        if !steps.is_empty() {
            self.session.update(cx, |session, cx| {
                session.step_retouch_brush(steps, cx);
            });
        }
        true
    }

    fn follows_pointer(&self, cx: &App) -> bool {
        self.session.read(cx).retouch().is_some()
    }

    fn cursor(
        &self,
        position: Point<Pixels>,
        photo: ImagePlacement,
        cx: &App,
    ) -> Option<CursorStyle> {
        self.view(photo, cx)?;
        if self.handle_at(position, photo, cx).is_some() {
            return Some(CursorStyle::OpenHand);
        }
        photo
            .contains(pair(position))
            .then_some(CursorStyle::Crosshair)
    }
}

/// A spot in the window.
struct Shown {
    target: Vec<Point<Pixels>>,
    source: Vec<Point<Pixels>>,
    radius: f32,
}

impl Shown {
    fn of(spot: &RetouchSpot, photo: ImagePlacement, view: &ToolView) -> Self {
        let outline = SpotOutline::of(spot, view);
        let path = |points: Vec<(f64, f64)>| {
            points
                .into_iter()
                .map(|position| screen(photo, position))
                .collect()
        };
        Self {
            target: path(outline.target),
            source: path(outline.source),
            radius: view.units_to_screen(f64::from(spot.radius)) as f32,
        }
    }

    fn paint_target(&self, color: Hsla, width: f32, window: &mut Window) {
        paint_area(&self.target, self.radius, color, width, window);
    }

    fn paint_source(&self, color: Hsla, window: &mut Window) {
        paint_area(&self.source, self.radius, color, 1.0, window);
    }

    /// The line from the edge of the source to the edge of the target.
    fn paint_link(&self, window: &mut Window) {
        let (Some(from), Some(to)) = (self.source.first(), self.target.first()) else {
            return;
        };
        let along = *to - *from;
        let length = along.x.as_f32().hypot(along.y.as_f32());
        if length > 2.0 * self.radius {
            let edge = along * (self.radius / length);
            halo(&[*from + edge, *to - edge], 1.0, window);
        }
    }
}

/// The outline of what a circle of `radius` covers along `path`.
fn paint_area(path: &[Point<Pixels>], radius: f32, color: Hsla, width: f32, window: &mut Window) {
    match path {
        [] => {}
        [center] => ring(*center, radius, color, width, window),
        _ => halo_in(&stroke_outline(path, radius), width, color, window),
    }
}

/// A closed line around the stroke along `path`: along its one side, around its end, back along
/// the other side and around its start.
fn stroke_outline(path: &[Point<Pixels>], radius: f32) -> Vec<Point<Pixels>> {
    let last = path.len() - 1;
    // The direction of the stroke at a point, between its neighbors.
    let angle = |index: usize| {
        let along = path[(index + 1).min(last)] - path[index.saturating_sub(1)];
        along.y.as_f32().atan2(along.x.as_f32())
    };
    let around = |index: usize, angle: f32| {
        path[index] + point(px(radius * angle.cos()), px(radius * angle.sin()))
    };
    let quarter = std::f32::consts::FRAC_PI_2;
    let cap = |index: usize, from: f32| {
        (0..=CAP_SEGMENTS).map(move |step| {
            let share = f32::from(step) / f32::from(CAP_SEGMENTS);
            around(index, from + share * std::f32::consts::PI)
        })
    };
    let mut outline: Vec<_> = (0..last)
        .map(|index| around(index, angle(index) - quarter))
        .collect();
    outline.extend(cap(last, angle(last) - quarter));
    outline.extend(
        (1..last)
            .rev()
            .map(|index| around(index, angle(index) + quarter)),
    );
    outline.extend(cap(0, angle(0) + quarter));
    outline
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_outline_of_a_stroke_keeps_its_radius_and_closes() {
        let path = [(10.0, 10.0), (50.0, 10.0), (90.0, 30.0)].map(|(x, y)| point(px(x), px(y)));
        let outline = stroke_outline(&path, 5.0);
        let to_path = |at: &Point<Pixels>| {
            let distance = |p: &Point<Pixels>| {
                let away = *at - *p;
                away.x.as_f32().hypot(away.y.as_f32())
            };
            path.iter().map(distance).fold(f32::INFINITY, f32::min)
        };
        for at in &outline {
            assert!((to_path(at) - 5.0).abs() < 1e-3, "{at:?}");
        }
        let (first, last) = (outline[0], outline[outline.len() - 1]);
        assert!((first.x - last.x).as_f32().abs() < 1e-3);
        assert!((first.y - last.y).as_f32().abs() < 1e-3);
        // Clockwise on screen: above the start first, then around the end.
        assert!((first.y.as_f32() - 5.0).abs() < 1e-3, "{first:?}");
        let rightmost = outline.iter().map(|p| p.x.as_f32()).fold(0.0, f32::max);
        assert!((rightmost - 95.0).abs() < 0.1, "{rightmost}");
    }
}
