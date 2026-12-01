//! Dragging on the photo to move the tone curve at the tone under the pointer.
//!
//! A press asks the worker for the tone there. When it arrives, [`ToneTargetDrag::grab`] picks
//! the curve point to move, and [`ToneTargetDrag::curve`] gives the curve for wherever the
//! pointer has gone since the press: up brightens that tone, down darkens it.

use rohditor_edit::ToneCurve;

/// How far the output of the grabbed point moves per logical pixel of drag. 500 pixels span the
/// whole range.
pub const TONE_TARGET_OUTPUT_PER_PIXEL: f32 = 0.002;

/// The curve and the point a drag moves.
#[derive(Debug, Clone)]
struct Grab {
    /// The curve as it was at the press, with the point added if it was needed.
    curve: ToneCurve,
    index: usize,
}

/// One press-and-drag of the tone targeting tool.
#[derive(Debug, Clone)]
pub struct ToneTargetDrag {
    /// Vertical pointer positions, in logical pixels, at the press and now.
    pressed: f32,
    pointer: f32,
    grab: Option<Grab>,
}

impl ToneTargetDrag {
    /// A press with the pointer at `y`, whose tone is not known yet.
    #[must_use]
    pub const fn pressed(y: f32) -> Self {
        Self {
            pressed: y,
            pointer: y,
            grab: None,
        }
    }

    /// The pointer is at `y` now.
    pub const fn moved(&mut self, y: f32) {
        self.pointer = y;
    }

    /// The tone under the press arrived: grab `curve` there (see
    /// [`ToneCurve::with_point_grabbed`]). `false` if no point can be grabbed.
    pub fn grab(&mut self, curve: &ToneCurve, input: f32) -> bool {
        self.grab = curve
            .with_point_grabbed(input)
            .map(|(curve, index)| Grab { curve, index });
        self.grab.is_some()
    }

    /// The curve for the pointer's position, or `None` while there is nothing to change: the
    /// tone is not known yet, or the pointer is where it was pressed.
    #[must_use]
    pub fn curve(&self) -> Option<ToneCurve> {
        let grab = self.grab.as_ref()?;
        if self.pointer == self.pressed {
            return None;
        }
        let [input, output] = grab.curve.points[grab.index];
        let up = self.pressed - self.pointer;
        let next = output + up * TONE_TARGET_OUTPUT_PER_PIXEL;
        Some(grab.curve.with_point_moved(grab.index, [input, next]))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn s_curve() -> ToneCurve {
        ToneCurve::through(&[[0.25, 0.18], [0.5, 0.5], [0.75, 0.84]])
    }

    #[test]
    fn nothing_changes_before_the_tone_arrives_or_the_pointer_moves() {
        let mut drag = ToneTargetDrag::pressed(300.0);
        drag.moved(200.0);
        assert_eq!(drag.curve(), None, "tone not known yet");
        assert!(drag.grab(&s_curve(), 0.5));
        assert!(drag.curve().is_some(), "the earlier movement counts");
        drag.moved(300.0);
        assert_eq!(drag.curve(), None, "back where it was pressed");
    }

    #[test]
    fn dragging_up_brightens_the_grabbed_tone_and_down_darkens_it() {
        let mut drag = ToneTargetDrag::pressed(300.0);
        assert!(drag.grab(&s_curve(), 0.52));
        drag.moved(250.0);
        let up = drag.curve().expect("moved");
        assert!((up.points[2][1] - 0.6).abs() < 1.0e-6, "{:?}", up.points);
        assert_eq!(up.points[2][0], 0.5, "the point only moves vertically");
        drag.moved(350.0);
        let down = drag.curve().expect("moved");
        assert!(
            (down.points[2][1] - 0.4).abs() < 1.0e-6,
            "{:?}",
            down.points
        );
    }

    #[test]
    fn a_new_point_is_added_where_none_is_near_and_start_on_the_curve() {
        let curve = s_curve();
        let mut drag = ToneTargetDrag::pressed(0.0);
        assert!(drag.grab(&curve, 0.62));
        drag.moved(-50.0);
        let moved = drag.curve().expect("moved");
        assert_eq!(moved.points.len(), curve.points.len() + 1);
        let [input, output] = moved.points[3];
        assert_eq!(input, 0.62);
        assert!((output - (curve.evaluate(0.62) + 0.1)).abs() < 1.0e-6);
        moved.validate().expect("valid");
    }

    #[test]
    fn the_drag_stops_at_the_neighbouring_points() {
        let mut drag = ToneTargetDrag::pressed(0.0);
        assert!(drag.grab(&s_curve(), 0.5));
        drag.moved(-10_000.0);
        assert_eq!(drag.curve().expect("moved").points[2], [0.5, 0.84]);
        drag.moved(10_000.0);
        assert_eq!(drag.curve().expect("moved").points[2], [0.5, 0.18]);
    }

    #[test]
    fn a_tone_with_no_room_for_a_point_grabs_nothing() {
        let mut drag = ToneTargetDrag::pressed(0.0);
        assert!(!drag.grab(&s_curve(), 0.001), "too close to the end");
        drag.moved(-50.0);
        assert_eq!(drag.curve(), None);
    }
}
