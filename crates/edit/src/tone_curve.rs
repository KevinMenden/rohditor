//! The free point tone curve on luminance, and the table it is rendered with.
//!
//! Points are `[input, output]` pairs on sRGB-encoded axes, as an editor and a
//! histogram show them, so evenly spaced points are evenly spaced to the eye.
//! The pipeline works on linear luminance: [`ToneCurve::evaluate_linear`]
//! encodes, evaluates the monotone spline and decodes again.
//!
//! The end points start at `(0, 0)` and `(1, 1)` and can be moved, which gives a
//! faded look (lifted black, lowered white). Tones left of the first point take
//! its output, tones right of the last point take its output.
//!
//! Linear values outside `0..=1` follow the ends without a jump: values above 1
//! (HDR highlights) go on from the output at 1 with unit slope, and negative
//! working samples take the output of a moved first point. With unmoved ends both
//! pass through unchanged.

use rohditor_color::{linear_srgb_to_srgb, srgb_to_linear_srgb};
use serde::{Deserialize, Serialize};

use crate::light::sample_lut;
use crate::{EditError, monotone_spline};

/// Most points a curve may have, the two end points included.
pub const TONE_CURVE_MAX_POINTS: usize = 16;
/// Smallest horizontal distance between neighbouring points.
pub const TONE_CURVE_MIN_SPACING: f32 = 0.01;
/// How close, on the input axis, a point must be for [`ToneCurve::with_point_grabbed`]
/// to take it instead of adding another.
pub const TONE_CURVE_GRAB_RADIUS: f32 = 0.05;
/// Rounding allowance on the spacing, so a point moved right up to its
/// neighbour stays valid.
pub(crate) const SPACING_TOLERANCE: f32 = 1.0e-5;
/// Number of samples in [`ToneCurveLut`].
pub const TONE_CURVE_LUT_SIZE: usize = 4_096;

const START: [f32; 2] = [0.0, 0.0];
const END: [f32; 2] = [1.0, 1.0];

/// Luminance curve through free control points, evaluated after the Light
/// controls. Recipes of an older schema, which had four fixed offsets here,
/// deserialize to the identity curve.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ToneCurve {
    /// Sorted by input. The first and last are the end points, which cannot be
    /// removed.
    #[serde(default = "identity_points")]
    pub points: Vec<[f32; 2]>,
}

fn identity_points() -> Vec<[f32; 2]> {
    vec![START, END]
}

impl Default for ToneCurve {
    fn default() -> Self {
        Self {
            points: identity_points(),
        }
    }
}

impl ToneCurve {
    /// A curve through `points`, sorted by input, from `(0, 0)` to `(1, 1)`. A
    /// point at input 0 or 1 takes the place of that end point. The points are
    /// not checked; see [`Self::validate`].
    #[must_use]
    pub fn through(points: &[[f32; 2]]) -> Self {
        let mut all = Vec::with_capacity(points.len() + 2);
        if points.first().is_none_or(|first| first[0] != START[0]) {
            all.push(START);
        }
        all.extend_from_slice(points);
        if points.last().is_none_or(|last| last[0] != END[0]) {
            all.push(END);
        }
        Self { points: all }
    }

    /// Check the contract the evaluation and the editing rely on.
    pub fn validate(&self) -> Result<(), EditError> {
        self.validate_as("light.tone_curve.points")
    }

    /// [`Self::validate`], naming `field` in the error so a curve held
    /// elsewhere in the recipe reports where it is.
    pub(crate) fn validate_as(&self, field: &'static str) -> Result<(), EditError> {
        let error = |reason: String| EditError { field, reason };
        let count = self.points.len();
        if !(2..=TONE_CURVE_MAX_POINTS).contains(&count) {
            return Err(error(format!(
                "{count} points is outside 2..={TONE_CURVE_MAX_POINTS}"
            )));
        }
        // Also rejects NaN.
        if !(self.points.iter().flatten()).all(|value| (0.0..=1.0).contains(value)) {
            return Err(error("points must be within 0..=1".to_owned()));
        }
        for pair in self.points.windows(2) {
            let ([x0, y0], [x1, y1]) = (pair[0], pair[1]);
            if x1 - x0 < TONE_CURVE_MIN_SPACING - SPACING_TOLERANCE {
                return Err(error(format!(
                    "inputs must increase by at least {TONE_CURVE_MIN_SPACING}"
                )));
            }
            if y1 < y0 {
                return Err(error("outputs must not decrease".to_owned()));
            }
        }
        Ok(())
    }

    /// Whether the curve changes nothing. A monotone cubic through points on
    /// the diagonal is the diagonal, but an end moved along it still holds the
    /// tones beyond it.
    #[must_use]
    pub fn is_identity(&self) -> bool {
        !self.start_moved()
            && self.points.last() == Some(&END)
            && self.points.iter().all(|[x, y]| x == y)
    }

    /// Whether the first point is not at `(0, 0)`, so that negative working
    /// samples take its output instead of passing through.
    #[must_use]
    pub fn start_moved(&self) -> bool {
        self.points.first() != Some(&START)
    }

    /// The curve on its own sRGB-encoded axes. Inputs beyond an end point take
    /// its output; NaN stays NaN.
    #[must_use]
    pub fn evaluate(&self, input: f32) -> f32 {
        monotone_spline::evaluate(&self.points, input)
    }

    /// The curve on linear luminance, as the pipeline applies it; see the
    /// module documentation for inputs outside `0..=1`.
    #[must_use]
    pub fn evaluate_linear(&self, input: f32) -> f32 {
        let within = |input: f32| {
            // Encoding 1 and decoding it again gives slightly less, which would move every
            // value above 1 of a curve that keeps white.
            if input == 1.0 && self.evaluate(1.0) == 1.0 {
                return 1.0;
            }
            srgb_to_linear_srgb(self.evaluate(linear_srgb_to_srgb(input)))
        };
        extend(input, self.start_moved(), within)
    }

    /// Where a point at `input` would go, or `None` if the curve is full or
    /// `input` is too close to another point. The point is put on the curve,
    /// so adding it changes nothing until it is moved.
    #[must_use]
    pub fn with_point_added(&self, input: f32) -> Option<(Self, usize)> {
        if self.points.len() >= TONE_CURVE_MAX_POINTS || !input.is_finite() {
            return None;
        }
        let index = self.points.partition_point(|point| point[0] < input);
        let (before, after) = (
            self.points.get(index.checked_sub(1)?)?,
            self.points.get(index)?,
        );
        if input - before[0] < TONE_CURVE_MIN_SPACING || after[0] - input < TONE_CURVE_MIN_SPACING {
            return None;
        }
        let mut next = self.clone();
        next.points.insert(index, [input, self.evaluate(input)]);
        Some((next, index))
    }

    /// The point a drag on the photo grabs at the tone `input` (on the curve's
    /// input axis): the nearest point between the ends within
    /// [`TONE_CURVE_GRAB_RADIUS`], or else a new point on the curve at `input`.
    /// An end point is only grabbed by tones beyond it, or too close to it for a
    /// new point, because moving it moves all the tones beyond it. `None` if the
    /// curve is full. The curve is only changed by the point that was added;
    /// move the point with [`Self::with_point_moved`].
    #[must_use]
    pub fn with_point_grabbed(&self, input: f32) -> Option<(Self, usize)> {
        if !input.is_finite() {
            return None;
        }
        let last = self.points.len() - 1;
        // A point between the ends does not move an end's tone or the tones beyond it.
        // The tolerance covers a clipped tone that rounds to just inside an end.
        let between_the_ends = input > self.points[0][0] + SPACING_TOLERANCE
            && input < self.points[last][0] - SPACING_TOLERANCE;
        let nearest = (0..self.points.len())
            .filter(|&index| between_the_ends && self.is_removable(index))
            .map(|index| (index, (self.points[index][0] - input).abs()))
            .filter(|&(_, distance)| distance <= TONE_CURVE_GRAB_RADIUS)
            .min_by(|left, right| left.1.total_cmp(&right.1));
        if let Some((index, _)) = nearest {
            return Some((self.clone(), index));
        }
        if input < self.points[0][0] + TONE_CURVE_MIN_SPACING {
            Some((self.clone(), 0))
        } else if input > self.points[last][0] - TONE_CURVE_MIN_SPACING {
            Some((self.clone(), last))
        } else {
            self.with_point_added(input)
        }
    }

    /// Whether the point can be removed: every point but the ends.
    #[must_use]
    pub fn is_removable(&self, index: usize) -> bool {
        index > 0 && index + 1 < self.points.len()
    }

    /// The curve with the point at `index` moved towards `to`. It stops short
    /// of its neighbours and at the edges of the axes, so the points stay in
    /// order and the curve monotone.
    #[must_use]
    pub fn with_point_moved(&self, index: usize, to: [f32; 2]) -> Self {
        let mut next = self.clone();
        if index >= self.points.len() || !to.iter().all(|value| value.is_finite()) {
            return next;
        }
        let before = index.checked_sub(1).map(|before| self.points[before]);
        let after = self.points.get(index + 1);
        let [x0, y0] = before.map_or(START, |[x, y]| [x + TONE_CURVE_MIN_SPACING, y]);
        let [x1, y1] = after.map_or(END, |[x, y]| [x - TONE_CURVE_MIN_SPACING, *y]);
        // Not `clamp`, which panics when rounding leaves no room between the neighbours.
        next.points[index] = [to[0].min(x1).max(x0), to[1].clamp(y0, y1)];
        next
    }

    /// The curve without the point at `index`. The end points stay.
    #[must_use]
    pub fn with_point_removed(&self, index: usize) -> Self {
        let mut next = self.clone();
        if self.is_removable(index) {
            next.points.remove(index);
        }
        next
    }
}

/// Continue `within`, a curve over linear `0..=1`, to all inputs. Above 1 it goes
/// on with unit slope, so a brighter input never becomes darker. Below 0 it stays
/// at the output of 0 if `start_moved`, and is the identity otherwise. NaN stays
/// NaN.
#[inline]
fn extend(input: f32, start_moved: bool, within: impl Fn(f32) -> f32) -> f32 {
    if input > 1.0 {
        // In this order, a curve that keeps 1 keeps the input exactly.
        input + (within(1.0) - 1.0)
    } else if input < 0.0 {
        if start_moved { within(0.0) } else { input }
    } else {
        within(input)
    }
}

/// [`ToneCurve::evaluate_linear`] sampled over linear luminance `0..=1`, built
/// once per render so a pixel costs one lookup. The CPU interpolates it and
/// the GPU uploads the same values.
#[derive(Debug, Clone, PartialEq)]
pub struct ToneCurveLut {
    values: [f32; TONE_CURVE_LUT_SIZE],
    start_moved: bool,
}

impl ToneCurveLut {
    #[must_use]
    pub fn new(curve: &ToneCurve) -> Self {
        let denominator = (TONE_CURVE_LUT_SIZE - 1) as f32;
        let values = std::array::from_fn(|index| curve.evaluate_linear(index as f32 / denominator));
        Self {
            values,
            start_moved: curve.start_moved(),
        }
    }

    /// Evaluate with linear interpolation, and outside `0..=1` as
    /// [`ToneCurve::evaluate_linear`].
    #[inline]
    #[must_use]
    pub fn sample(&self, input: f32) -> f32 {
        extend(input, self.start_moved, |input| {
            sample_lut(&self.values, input)
        })
    }

    /// The output at 0: above 0 when the curve lifts black.
    #[must_use]
    pub const fn black(&self) -> f32 {
        self.values[0]
    }

    /// Packed samples for a GPU storage-buffer upload.
    #[must_use]
    pub const fn values(&self) -> &[f32; TONE_CURVE_LUT_SIZE] {
        &self.values
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn s_curve() -> ToneCurve {
        ToneCurve::through(&[[0.25, 0.18], [0.5, 0.5], [0.75, 0.84]])
    }

    fn assert_monotone(curve: &ToneCurve) {
        let mut previous = 0.0;
        for step in 0..=2_000 {
            let value = curve.evaluate(step as f32 / 2_000.0);
            assert!(
                value >= previous && (0.0..=1.0).contains(&value),
                "{curve:?} at step {step}"
            );
            previous = value;
        }
    }

    #[test]
    fn identity_changes_nothing() {
        let identity = ToneCurve::default();
        identity.validate().expect("the default is valid");
        assert!(identity.is_identity());
        let lut = ToneCurveLut::new(&identity);
        for step in 0..=1_000 {
            let input = step as f32 / 1_000.0;
            assert!((identity.evaluate_linear(input) - input).abs() < 1.0e-6);
            assert!((lut.sample(input) - input).abs() < 1.0e-6);
        }
        let on_diagonal = ToneCurve::through(&[[0.3, 0.3], [0.6, 0.6]]);
        assert!(on_diagonal.is_identity());
        assert!((on_diagonal.evaluate(0.45) - 0.45).abs() < 1.0e-6);
    }

    #[test]
    fn end_points_and_control_points_are_kept() {
        let curve = s_curve();
        curve.validate().expect("valid");
        assert!(!curve.is_identity());
        for [x, y] in &curve.points {
            assert!((curve.evaluate(*x) - y).abs() < 1.0e-6);
        }
        assert_eq!(curve.evaluate_linear(0.0), 0.0);
        assert!((curve.evaluate_linear(1.0) - 1.0).abs() < 1.0e-6);
    }

    #[test]
    fn inputs_outside_the_unit_range_pass_through_unmoved_ends() {
        let curve = s_curve();
        let lut = ToneCurveLut::new(&curve);
        for input in [-0.5, -1.0e-4, 1.0001, 4.0, f32::INFINITY] {
            assert_eq!(curve.evaluate_linear(input), input);
            assert_eq!(lut.sample(input), input);
        }
        assert!(curve.evaluate_linear(f32::NAN).is_nan());
        assert!(lut.sample(f32::NAN).is_nan());
    }

    #[test]
    fn extreme_points_stay_monotone_without_overshoot() {
        let spacing = TONE_CURVE_MIN_SPACING;
        let curves = [
            // A step: flat, vertical at the minimum spacing, flat.
            ToneCurve::through(&[[0.5, 0.0], [0.5 + spacing, 1.0]]),
            // Crushed shadows and a hard shoulder.
            ToneCurve::through(&[[0.3, 0.0], [0.31, 0.02], [0.9, 1.0]]),
            // Uneven spacing with a near-flat middle.
            ToneCurve::through(&[[0.02, 0.3], [0.5, 0.31], [0.98, 0.99]]),
            ToneCurve::through(&[[0.1, 0.9], [0.9, 0.9]]),
        ];
        for curve in &curves {
            curve.validate().expect("valid");
            assert_monotone(curve);
        }
    }

    #[test]
    fn an_asymmetric_curve_bends_between_its_points() {
        let curve = ToneCurve::through(&[[0.2, 0.3], [0.7, 0.75]]);
        // Lifted shadows stay above the diagonal, and less so towards white.
        let low = curve.evaluate(0.1);
        let high = curve.evaluate(0.9);
        assert!(low > 0.1 && low < 0.3, "{low}");
        assert!(high > 0.9 && high < 1.0, "{high}");
        assert!(low - 0.1 > high - 0.9);
        // In linear light the same curve brightens too.
        assert!(curve.evaluate_linear(0.05) > 0.05);
    }

    #[test]
    fn the_lut_matches_the_curve() {
        let curve = ToneCurve::through(&[[0.1, 0.03], [0.4, 0.62], [0.8, 0.83]]);
        let lut = ToneCurveLut::new(&curve);
        for step in 0..=997 {
            let input = step as f32 / 997.0;
            let exact = curve.evaluate_linear(input);
            assert!((lut.sample(input) - exact).abs() < 2.0e-4, "at {input}");
        }
    }

    #[test]
    fn validation_rejects_malformed_curves() {
        let crowded: Vec<_> = (1..TONE_CURVE_MAX_POINTS - 1)
            .map(|index| {
                let x = index as f32 / TONE_CURVE_MAX_POINTS as f32;
                [x, x]
            })
            .collect();
        assert!(ToneCurve::through(&crowded).validate().is_ok());
        let mut full = crowded;
        full.push([0.99, 0.99]);
        let invalid = [
            ToneCurve { points: vec![END] },
            ToneCurve::through(&[[0.0, 0.6], [1.0, 0.5]]),
            ToneCurve::through(&[[0.0, -0.1]]),
            ToneCurve {
                points: vec![[-0.1, 0.0], END],
            },
            ToneCurve {
                points: vec![START, [1.1, 1.0]],
            },
            ToneCurve {
                points: vec![[f32::NAN, 0.0], END],
            },
            ToneCurve::through(&[[0.6, 0.5], [0.4, 0.6]]),
            ToneCurve::through(&[[0.4, 0.5], [0.405, 0.6]]),
            ToneCurve::through(&[[0.4, 0.6], [0.6, 0.5]]),
            ToneCurve::through(&[[0.4, f32::NAN]]),
            ToneCurve::through(&[[f32::NAN, 0.4]]),
            ToneCurve::through(&full),
        ];
        for curve in invalid {
            assert!(curve.validate().is_err(), "{curve:?}");
        }
    }

    #[test]
    fn points_are_added_on_the_curve_and_keep_their_order_when_moved() {
        let curve = s_curve();
        let (added, index) = curve.with_point_added(0.6).expect("room for it");
        assert_eq!(index, 3);
        assert!((added.evaluate(0.6) - curve.evaluate(0.6)).abs() < 1.0e-6);
        assert!(curve.with_point_added(0.505).is_none(), "too close");
        assert!(curve.with_point_added(1.5).is_none());

        let moved = added.with_point_moved(index, [0.1, 1.0]);
        moved.validate().expect("still valid");
        assert_eq!(moved.points[index], [0.5 + TONE_CURVE_MIN_SPACING, 0.84]);

        let removed = added.with_point_removed(index);
        assert_eq!(removed, curve);
        assert_eq!(curve.with_point_removed(4), curve, "ends stay");
    }

    #[test]
    fn a_drag_on_the_photo_grabs_the_nearest_point_or_adds_one() {
        let curve = s_curve();
        // Nearest wins when two are in range: 0.5 is closer to 0.52 than 0.25 is.
        let (same, index) = curve.with_point_grabbed(0.52).expect("point in range");
        assert_eq!((same, index), (curve.clone(), 2));

        // Nothing within the radius of 0.62: a point goes on the curve there.
        let (added, index) = curve.with_point_grabbed(0.62).expect("room for it");
        assert_eq!(index, 3);
        assert_eq!(added.points.len(), curve.points.len() + 1);
        assert!((added.evaluate(0.62) - curve.evaluate(0.62)).abs() < 1.0e-6);

        // Only a tone at or beyond an end point grabs it.
        assert_eq!(curve.with_point_grabbed(0.005), Some((curve.clone(), 0)));
        assert_eq!(curve.with_point_grabbed(1.0), Some((curve.clone(), 4)));
        let (_, index) = curve.with_point_grabbed(0.03).expect("room for it");
        assert_eq!(index, 1, "a new point");
        let crushed = curve.with_point_moved(0, [0.1, 0.0]);
        assert_eq!(crushed.with_point_grabbed(0.04), Some((crushed.clone(), 0)));
        // Also with another point nearby, which would not move that tone.
        let crowded = curve.with_point_moved(0, [0.22, 0.0]);
        assert_eq!(crowded.with_point_grabbed(0.21), Some((crowded.clone(), 0)));
        // Nor the tone exactly at an end, at either end of the curve.
        let near_the_ends = curve
            .with_point_moved(1, [0.03, 0.02])
            .with_point_moved(3, [0.97, 0.98]);
        assert_eq!(
            near_the_ends.with_point_grabbed(0.0),
            Some((near_the_ends.clone(), 0))
        );
        assert_eq!(
            near_the_ends.with_point_grabbed(1.0 - f32::EPSILON),
            Some((near_the_ends.clone(), 4))
        );

        // A full curve takes no more points.
        assert!(curve.with_point_grabbed(f32::NAN).is_none());
        let crowded: Vec<_> = (1..TONE_CURVE_MAX_POINTS - 1)
            .map(|index| [index as f32 / 16.0, index as f32 / 16.0])
            .collect();
        let full = ToneCurve::through(&crowded);
        assert_eq!(full.points.len(), TONE_CURVE_MAX_POINTS);
        assert!(full.with_point_grabbed(0.5 + 0.03).is_some(), "takes 0.5");
    }

    #[test]
    fn a_grabbed_point_follows_the_drag_up_to_its_neighbours() {
        let (grabbed, index) = s_curve().with_point_grabbed(0.5).expect("point");
        let up = grabbed.with_point_moved(index, [0.5, 0.6]);
        assert_eq!(up.points[index], [0.5, 0.6]);
        assert!(up.evaluate(0.5) > s_curve().evaluate(0.5));
        up.validate().expect("valid");
        // Dragged far past the neighbour above, it stops at that neighbour.
        let top = grabbed.with_point_moved(index, [0.5, 3.0]);
        assert_eq!(top.points[index], [0.5, 0.84]);
        let bottom = grabbed.with_point_moved(index, [0.5, -3.0]);
        assert_eq!(bottom.points[index], [0.5, 0.18]);
    }

    /// Lifted black and lowered white, moved along both axes.
    fn faded() -> ToneCurve {
        ToneCurve {
            points: vec![[0.05, 0.12], [0.4, 0.42], [0.9, 0.8]],
        }
    }

    #[test]
    fn tones_beyond_a_moved_end_take_its_output() {
        let curve = faded();
        curve.validate().expect("valid");
        assert!(!curve.is_identity());
        assert_monotone(&curve);
        for input in [0.0, 0.03, 0.05] {
            assert_eq!(curve.evaluate(input), 0.12);
        }
        for input in [0.9, 0.95, 1.0] {
            assert_eq!(curve.evaluate(input), 0.8);
        }
        assert!((curve.evaluate(0.4) - 0.42).abs() < 1.0e-6);
        // An end on the diagonal still holds the tones beyond it.
        let on_diagonal = ToneCurve {
            points: vec![[0.1, 0.1], END],
        };
        assert!(!on_diagonal.is_identity());
        assert_eq!(on_diagonal.evaluate(0.02), 0.1);
    }

    #[test]
    fn values_outside_the_unit_range_follow_moved_ends_without_a_jump() {
        let curve = faded();
        let lut = ToneCurveLut::new(&curve);
        let (black, white) = (srgb_to_linear_srgb(0.12), srgb_to_linear_srgb(0.8));
        assert!((lut.black() - black).abs() < 1.0e-6);
        for sample in
            [&|x| curve.evaluate_linear(x), &|x| lut.sample(x)] as [&dyn Fn(f32) -> f32; 2]
        {
            for input in [-3.0, -0.01, 0.0] {
                assert!((sample(input) - black).abs() < 1.0e-6, "at {input}");
            }
            for input in [1.0, 1.0001, 1.5, 4.0] {
                let expected = white + input - 1.0;
                assert!((sample(input) - expected).abs() < 1.0e-6, "at {input}");
            }
            let mut previous = f32::MIN;
            for step in -200..=600 {
                let output = sample(step as f32 / 200.0);
                assert!(output >= previous, "falls at step {step}");
                previous = output;
            }
            assert!(sample(f32::NAN).is_nan());
        }
        // Each end follows its own rule.
        let lowered_white = ToneCurveLut::new(&ToneCurve::through(&[[1.0, 0.9]]));
        assert_eq!(lowered_white.sample(-0.02), -0.02);
        let lifted_black = ToneCurveLut::new(&ToneCurve::through(&[[0.0, 0.1]]));
        assert_eq!(lifted_black.sample(2.5), 2.5);
    }

    #[test]
    fn points_at_the_edges_take_the_place_of_the_ends() {
        let curve = ToneCurve::through(&[[0.0, 0.1], [0.5, 0.5], [1.0, 0.9]]);
        assert_eq!(curve.points, [[0.0, 0.1], [0.5, 0.5], [1.0, 0.9]]);
    }

    #[test]
    fn ends_move_along_both_axes_up_to_their_neighbour_and_the_edges() {
        let curve = s_curve();
        let moved = curve
            .with_point_moved(0, [0.05, 0.1])
            .with_point_moved(4, [0.95, 0.9]);
        moved.validate().expect("valid");
        assert_eq!(moved.points[0], [0.05, 0.1]);
        assert_eq!(moved.points[4], [0.95, 0.9]);
        assert_eq!(moved.with_point_removed(0), moved);

        let far = curve
            .with_point_moved(0, [0.9, 0.9])
            .with_point_moved(4, [0.1, 0.1]);
        far.validate().expect("valid");
        assert_eq!(far.points[0], [0.25 - TONE_CURVE_MIN_SPACING, 0.18]);
        assert_eq!(far.points[4], [0.75 + TONE_CURVE_MIN_SPACING, 0.84]);
        let out = curve
            .with_point_moved(0, [-1.0, -1.0])
            .with_point_moved(4, [2.0, 2.0]);
        assert_eq!(out, curve);
    }

    #[test]
    fn old_four_offset_curves_deserialize_to_the_identity() {
        let old = r#"{"shadows":0.1,"darks":0.0,"lights":-0.05,"highlights":0.0}"#;
        let curve: ToneCurve = serde_json::from_str(old).expect("ignored");
        assert_eq!(curve, ToneCurve::default());
    }
}
