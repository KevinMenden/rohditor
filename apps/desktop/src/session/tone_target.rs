//! The tone targeting tool: a drag on the photo adjusts the tone curve or a Light slider at the
//! tone under the pointer.
//!
//! The press asks the worker for the tone; the drag state itself is `ToneTargetDrag` in the
//! engine. Everything the drag changes is one undo step.

use gpui::Context;
use rohditor_engine::tools::{Picker, ToneTargetDrag, ToneTargetEdit};

use super::{EditPhase, Session};

impl Session {
    /// Whether the tone targeting tool is on.
    pub fn targets_tone(&self) -> bool {
        matches!(self.picker(), Some(Picker::ToneTarget(_)))
    }

    /// A press at `position`, 0 to 1 over the photo, with the pointer `y` logical pixels down the
    /// window.
    pub fn begin_tone_target(&mut self, position: (f64, f64), y: f32, cx: &mut Context<Self>) {
        let Some(Picker::ToneTarget(target)) = self.picker() else {
            return;
        };
        if let Some(document) = self.document.as_mut() {
            let options = self.renderer.preview_options();
            document.pick(
                &self.renderer.coordinator,
                Picker::ToneTarget(target),
                position,
                options,
            );
        }
        self.tone_drag = Some(ToneTargetDrag::pressed(target, y));
        self.tick(cx);
    }

    /// The pointer is `y` logical pixels down the window.
    pub fn drag_tone_target(&mut self, y: f32, cx: &mut Context<Self>) {
        if let Some(drag) = self.tone_drag.as_mut() {
            drag.moved(y);
            self.apply_tone_drag(cx);
        }
    }

    /// The button went up. The tool stays on for the next press.
    pub fn end_tone_target(&mut self, cx: &mut Context<Self>) {
        if self.tone_drag.take().is_none() {
            return;
        }
        // A tone that is still on its way is of no use any more.
        self.tone_sampled = None;
        if let Some(document) = self.document.as_mut() {
            document.cancel_pick();
        }
        self.finish_gesture(None, cx);
    }

    /// The tone under the press arrived (see `tick`): grab the curve point or slider for it, and follow the pointer
    /// to where it has gone meanwhile.
    pub(super) fn grab_sampled_tone(&mut self, cx: &mut Context<Self>) {
        let Some(input) = self.tone_sampled.take() else {
            return;
        };
        let (Some(drag), Some(document)) = (self.tone_drag.as_mut(), self.document.as_ref()) else {
            return;
        };
        drag.grab(document.edits.recipe(), &document.default_recipe(), input);
        self.apply_tone_drag(cx);
    }

    fn apply_tone_drag(&mut self, cx: &mut Context<Self>) {
        match self.tone_drag.as_ref().and_then(ToneTargetDrag::edit) {
            Some(ToneTargetEdit::Curve(curve)) => {
                self.set_tone_curve(curve, EditPhase::Dragging, cx);
            }
            // As a drag on the slider itself.
            Some(ToneTargetEdit::Slider { parameter, value }) => {
                self.set_parameter(parameter, value, EditPhase::Dragging, cx);
            }
            None => {}
        }
    }
}
