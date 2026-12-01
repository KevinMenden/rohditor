//! Drags on the photo while the tone targeting tool is on.

use gpui::{
    App, Context, CursorStyle, Entity, MouseDownEvent, MouseMoveEvent, Pixels, Point, Window,
};
use rohditor_engine::view::ImagePlacement;

use super::Viewport;
use super::overlay::{Overlay, pair};
use crate::session::Session;

pub struct ToneTargetOverlay(pub Entity<Session>);

impl Overlay for ToneTargetOverlay {
    fn paint(&self, _: ImagePlacement, _: &mut Window, _: &mut App) {}

    fn press(
        &mut self,
        event: &MouseDownEvent,
        photo: ImagePlacement,
        _: &mut Window,
        cx: &mut Context<Viewport>,
    ) -> bool {
        let reacts = self.0.read(cx).targets_tone() && photo.contains(pair(event.position));
        if reacts {
            let position = photo.to_image_clamped(pair(event.position));
            let y = event.position.y.as_f32();
            self.0
                .update(cx, |session, cx| session.begin_tone_target(position, y, cx));
        }
        reacts
    }

    fn drag(
        &mut self,
        moves: &[MouseMoveEvent],
        _: ImagePlacement,
        _: &mut Window,
        cx: &mut Context<Viewport>,
    ) {
        // Only where the pointer ended up counts; the tone moves with it, not along its path.
        if let Some(last) = moves.last() {
            let y = last.position.y.as_f32();
            self.0
                .update(cx, |session, cx| session.drag_tone_target(y, cx));
        }
    }

    fn release(&mut self, _: &mut Window, cx: &mut Context<Viewport>) {
        self.0.update(cx, Session::end_tone_target);
    }

    fn cursor(
        &self,
        position: Point<Pixels>,
        photo: ImagePlacement,
        cx: &App,
    ) -> Option<CursorStyle> {
        (self.0.read(cx).targets_tone() && photo.contains(pair(position)))
            .then_some(CursorStyle::ResizeUpDown)
    }
}
