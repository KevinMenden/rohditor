//! Dragging on the photo to adjust the tone under the pointer.
//!
//! A press asks the worker for the tone there. When it arrives, [`ToneTargetDrag::grab`] picks
//! what to move, depending on the [`ToneTarget`]: a point of the tone curve, or the Light slider
//! (Blacks, Shadows, Highlights or Whites) that moves that tone most. [`ToneTargetDrag::edit`]
//! gives the change for wherever the pointer has gone since the press: up brightens that tone,
//! down darkens it.

use rohditor_edit::{EditRecipe, Parameter, ToneCurve, tone_slider_at};

/// How far the output of the grabbed point moves per logical pixel of drag. 500 pixels span the
/// whole range.
pub const TONE_TARGET_OUTPUT_PER_PIXEL: f32 = 0.002;

/// How far the grabbed slider moves per logical pixel of drag. 500 pixels span the whole
/// `-1..1` range.
pub const TONE_TARGET_SLIDER_PER_PIXEL: f32 = 0.004;

/// What the tone targeting tool adjusts.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ToneTarget {
    /// A point of the tone curve, which is added where none is near.
    Curve,
    /// The Light slider that moves the tone most (see [`tone_slider_at`]). The sampled tone is
    /// the linear luminance entering the Light controls, not the curve's encoded one.
    Sliders,
}

/// What a press has grabbed.
#[derive(Debug, Clone)]
enum Grab {
    Curve {
        /// The curve as it was at the press, with the point added if it was needed.
        curve: ToneCurve,
        index: usize,
    },
    Slider {
        parameter: Parameter,
        /// The slider's value at the press.
        start: f32,
    },
}

/// The change for the pointer's position.
#[derive(Debug, Clone, PartialEq)]
pub enum ToneTargetEdit {
    /// The whole tone curve.
    Curve(ToneCurve),
    /// A Light slider, already within its range.
    Slider { parameter: Parameter, value: f32 },
}

/// One press-and-drag of the tone targeting tool.
#[derive(Debug, Clone)]
pub struct ToneTargetDrag {
    target: ToneTarget,
    /// Vertical pointer positions, in logical pixels, at the press and now.
    pressed: f32,
    pointer: f32,
    grab: Option<Grab>,
}

impl ToneTargetDrag {
    /// A press adjusting `target` with the pointer at `y`, whose tone is not known yet.
    #[must_use]
    pub const fn pressed(target: ToneTarget, y: f32) -> Self {
        Self {
            target,
            pressed: y,
            pointer: y,
            grab: None,
        }
    }

    /// The pointer is at `y` now.
    pub const fn moved(&mut self, y: f32) {
        self.pointer = y;
    }

    /// The tone under the press arrived. Grabs the curve point there (see
    /// [`ToneCurve::with_point_grabbed`]) or the slider for that tone, starting from its value in
    /// `recipe` (`defaults` is what the parameter is relative to). `false` if nothing can be
    /// grabbed.
    pub fn grab(&mut self, recipe: &EditRecipe, defaults: &EditRecipe, input: f32) -> bool {
        self.grab = match self.target {
            ToneTarget::Curve => recipe
                .light
                .tone_curve
                .with_point_grabbed(input)
                .map(|(curve, index)| Grab::Curve { curve, index }),
            ToneTarget::Sliders => {
                let parameter = tone_slider_at(input);
                Some(Grab::Slider {
                    parameter,
                    start: parameter.get(recipe, defaults),
                })
            }
        };
        self.grab.is_some()
    }

    /// The change for the pointer's position, or `None` while there is nothing to change: the
    /// tone is not known yet, or the pointer is where it was pressed.
    #[must_use]
    pub fn edit(&self) -> Option<ToneTargetEdit> {
        let grab = self.grab.as_ref()?;
        if self.pointer == self.pressed {
            return None;
        }
        let up = self.pressed - self.pointer;
        Some(match grab {
            Grab::Curve { curve, index } => {
                let [input, output] = curve.points[*index];
                let next = output + up * TONE_TARGET_OUTPUT_PER_PIXEL;
                ToneTargetEdit::Curve(curve.with_point_moved(*index, [input, next]))
            }
            Grab::Slider { parameter, start } => {
                // Not clamped by the recipe setters, and an out-of-range recipe is dropped.
                let range = parameter.range();
                ToneTargetEdit::Slider {
                    parameter: *parameter,
                    value: (start + up * TONE_TARGET_SLIDER_PER_PIXEL)
                        .clamp(range.minimum, range.maximum),
                }
            }
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn s_curve() -> ToneCurve {
        ToneCurve::through(&[[0.25, 0.18], [0.5, 0.5], [0.75, 0.84]])
    }

    fn curve_recipe(curve: ToneCurve) -> EditRecipe {
        let mut recipe = EditRecipe::default();
        recipe.light.tone_curve = curve;
        recipe
    }

    fn curve_drag(y: f32) -> ToneTargetDrag {
        ToneTargetDrag::pressed(ToneTarget::Curve, y)
    }

    fn grab_curve(drag: &mut ToneTargetDrag, curve: ToneCurve, input: f32) -> bool {
        let recipe = curve_recipe(curve);
        drag.grab(&recipe, &EditRecipe::default(), input)
    }

    /// The curve of an edit that must be one.
    fn curve_of(edit: Option<ToneTargetEdit>) -> ToneCurve {
        match edit.expect("moved") {
            ToneTargetEdit::Curve(curve) => curve,
            other @ ToneTargetEdit::Slider { .. } => panic!("not a curve: {other:?}"),
        }
    }

    #[test]
    fn nothing_changes_before_the_tone_arrives_or_the_pointer_moves() {
        let mut drag = curve_drag(300.0);
        drag.moved(200.0);
        assert_eq!(drag.edit(), None, "tone not known yet");
        assert!(grab_curve(&mut drag, s_curve(), 0.5));
        assert!(drag.edit().is_some(), "the earlier movement counts");
        drag.moved(300.0);
        assert_eq!(drag.edit(), None, "back where it was pressed");
    }

    #[test]
    fn dragging_up_brightens_the_grabbed_tone_and_down_darkens_it() {
        let mut drag = curve_drag(300.0);
        assert!(grab_curve(&mut drag, s_curve(), 0.52));
        drag.moved(250.0);
        let up = curve_of(drag.edit());
        assert!((up.points[2][1] - 0.6).abs() < 1.0e-6, "{:?}", up.points);
        assert_eq!(up.points[2][0], 0.5, "the point only moves vertically");
        drag.moved(350.0);
        let down = curve_of(drag.edit());
        assert!(
            (down.points[2][1] - 0.4).abs() < 1.0e-6,
            "{:?}",
            down.points
        );
    }

    #[test]
    fn a_new_point_is_added_where_none_is_near_and_start_on_the_curve() {
        let curve = s_curve();
        let mut drag = curve_drag(0.0);
        assert!(grab_curve(&mut drag, curve.clone(), 0.62));
        drag.moved(-50.0);
        let moved = curve_of(drag.edit());
        assert_eq!(moved.points.len(), curve.points.len() + 1);
        let [input, output] = moved.points[3];
        assert_eq!(input, 0.62);
        assert!((output - (curve.evaluate(0.62) + 0.1)).abs() < 1.0e-6);
        moved.validate().expect("valid");
    }

    #[test]
    fn the_drag_stops_at_the_neighbouring_points() {
        let mut drag = curve_drag(0.0);
        assert!(grab_curve(&mut drag, s_curve(), 0.5));
        drag.moved(-10_000.0);
        assert_eq!(curve_of(drag.edit()).points[2], [0.5, 0.84]);
        drag.moved(10_000.0);
        assert_eq!(curve_of(drag.edit()).points[2], [0.5, 0.18]);
    }

    #[test]
    fn dragging_black_up_lifts_the_first_point() {
        let mut drag = curve_drag(0.0);
        assert!(grab_curve(&mut drag, s_curve(), 0.001));
        drag.moved(-50.0);
        let lifted = curve_of(drag.edit());
        assert_eq!(lifted.points.len(), s_curve().points.len());
        assert_eq!(lifted.points[0], [0.0, 0.1]);
    }

    #[test]
    fn a_full_curve_with_no_point_near_the_tone_grabs_nothing() {
        // Fourteen points between the ends, all in the shadows.
        let crowded: Vec<_> = (1..15).map(|index| [0.02 * index as f32; 2]).collect();
        let mut drag = curve_drag(0.0);
        assert!(!grab_curve(&mut drag, ToneCurve::through(&crowded), 0.7));
        drag.moved(-50.0);
        assert_eq!(drag.edit(), None);
    }

    fn slider_drag(y: f32) -> ToneTargetDrag {
        ToneTargetDrag::pressed(ToneTarget::Sliders, y)
    }

    /// Grab at `input` in a recipe with Shadows at 0.3, and drag to `y`.
    fn slider_edit_after_dragging(input: f32, y: f32) -> Option<ToneTargetEdit> {
        let mut recipe = EditRecipe::default();
        recipe.light.shadows = 0.3;
        let mut drag = slider_drag(300.0);
        assert!(drag.grab(&recipe, &EditRecipe::default(), input));
        drag.moved(y);
        drag.edit()
    }

    fn slider(parameter: Parameter, value: f32) -> Option<ToneTargetEdit> {
        Some(ToneTargetEdit::Slider { parameter, value })
    }

    #[test]
    fn the_slider_is_chosen_by_the_tone() {
        let parameter = |input| match slider_edit_after_dragging(input, 250.0) {
            Some(ToneTargetEdit::Slider { parameter, .. }) => parameter,
            other => panic!("not a slider: {other:?}"),
        };
        assert_eq!(parameter(0.02), Parameter::Blacks);
        assert_eq!(parameter(0.18), Parameter::Shadows);
        assert_eq!(parameter(0.7), Parameter::Highlights);
        assert_eq!(parameter(0.99), Parameter::Whites);
    }

    #[test]
    fn nothing_is_adjusted_before_the_tone_arrives_or_the_pointer_moves() {
        let mut drag = slider_drag(300.0);
        drag.moved(200.0);
        assert_eq!(drag.edit(), None, "tone not known yet");
        assert!(drag.grab(&EditRecipe::default(), &EditRecipe::default(), 0.18));
        assert!(drag.edit().is_some(), "the earlier movement counts");
        drag.moved(300.0);
        assert_eq!(drag.edit(), None, "back where it was pressed");
    }

    #[test]
    fn dragging_up_raises_the_slider_from_where_it_is_and_down_lowers_it() {
        // Shadows is at 0.3 in the recipe, so that is where the drag starts from.
        let Some(ToneTargetEdit::Slider { value, .. }) = slider_edit_after_dragging(0.18, 250.0)
        else {
            panic!("not a slider");
        };
        assert!((value - 0.5).abs() < 1.0e-6, "{value}");
        let Some(ToneTargetEdit::Slider { value, .. }) = slider_edit_after_dragging(0.18, 350.0)
        else {
            panic!("not a slider");
        };
        assert!((value - 0.1).abs() < 1.0e-6, "{value}");
    }

    #[test]
    fn the_slider_stops_at_the_ends_of_its_range() {
        assert_eq!(
            slider_edit_after_dragging(0.18, -10_000.0),
            slider(Parameter::Shadows, 1.0)
        );
        assert_eq!(
            slider_edit_after_dragging(0.18, 10_000.0),
            slider(Parameter::Shadows, -1.0)
        );
    }
}
