//! The point curves and the curve set with four sliders, as our tone and channel curves.

use rohditor_edit::{
    CurveChannel, RecipeSection, TONE_CURVE_MAX_POINTS, TONE_CURVE_MIN_SPACING, ToneCurve,
};

use super::Draft;
use super::parametric::ParametricCurve;
use crate::left_out::LeftOut;
use crate::value::Settings;

/// Ours never go down. A dip up to this deep is flattened; a curve with a deeper one, such as
/// one that turns the photo into a negative, is left out.
const DEEPEST_FLATTENED_DIP: f32 = 0.1;

const CHANNEL_CURVES: [(CurveChannel, &str); 3] = [
    (CurveChannel::Red, "ToneCurvePV2012Red"),
    (CurveChannel::Green, "ToneCurvePV2012Green"),
    (CurveChannel::Blue, "ToneCurvePV2012Blue"),
];

pub(super) fn convert(settings: &Settings, draft: &mut Draft) {
    if !settings.group_on("EnableToneCurve") {
        return;
    }
    let mut found = false;
    let point_curve = ["ToneCurvePV2012", "ToneCurve"]
        .iter()
        .find_map(|key| settings.points(key));
    if let Some(curve) = point_curve.and_then(|points| curve(&points, draft)) {
        found = true;
        draft.recipe.light.tone_curve = curve;
    }
    if let Some(parametric) = ParametricCurve::from_settings(settings) {
        found = true;
        // Lightroom applies the point curve to the result of the sliders.
        let points = &draft.recipe.light.tone_curve;
        draft.recipe.light.tone_curve = sampled(0.0, 1.0, |input| {
            points.evaluate(parametric.evaluate(input))
        });
    }
    for (channel, key) in CHANNEL_CURVES {
        let points = settings.points(key);
        if let Some(curve) = points.and_then(|points| curve(&points, draft)) {
            found = true;
            let curves = &mut draft.recipe.light.channel_curves;
            *curves = curves.with_curve(channel, curve);
        }
    }
    // Straight curves beside one that is left out must not reset the photo's.
    let light = &draft.recipe.light;
    let straight = light.tone_curve.is_identity() && light.channel_curves.is_identity();
    let only_straight_left = straight && draft.left_out.contains(&LeftOut::FallingCurve);
    if found && !only_straight_left {
        draft.sections.push(RecipeSection::ToneCurve);
    }
}

/// The curve through `points` (0 to 255), or `None` if they do not make one we can
/// have. The photo then keeps its own.
fn curve(points: &[[f32; 2]], draft: &mut Draft) -> Option<ToneCurve> {
    let mut kept: Vec<[f32; 2]> = Vec::with_capacity(points.len());
    let mut deepest_dip = 0.0_f32;
    for point in points {
        let [input, output] = point.map(|value| (value / 255.0).clamp(0.0, 1.0));
        // Of two points that are too close the later one stays, so that the end does.
        while (kept.last()).is_some_and(|previous| input - previous[0] < TONE_CURVE_MIN_SPACING) {
            kept.pop();
        }
        let floor = kept.last().map_or(0.0, |previous| previous[1]);
        deepest_dip = deepest_dip.max(floor - output);
        kept.push([input, output.max(floor)]);
    }
    if deepest_dip > 0.0 {
        draft.left_out.push(LeftOut::FallingCurve);
    }
    let [first, .., last] = kept.as_slice() else {
        return None;
    };
    if deepest_dip > DEEPEST_FLATTENED_DIP {
        return None;
    }
    let (start, end) = (first[0], last[0]);
    let curve = ToneCurve { points: kept };
    Some(if curve.points.len() <= TONE_CURVE_MAX_POINTS {
        curve
    } else {
        sampled(start, end, |input| curve.evaluate(input))
    })
}

/// `shape` between `start` and `end`, through as many points as a curve may have.
fn sampled(start: f32, end: f32, shape: impl Fn(f32) -> f32) -> ToneCurve {
    let last = TONE_CURVE_MAX_POINTS - 1;
    let mut floor = 0.0_f32;
    let points = (0..=last)
        .map(|index| {
            let input = start + (end - start) * index as f32 / last as f32;
            floor = floor.max(shape(input).clamp(0.0, 1.0));
            [input, floor]
        })
        .collect();
    ToneCurve { points }
}
