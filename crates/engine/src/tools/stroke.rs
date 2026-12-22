//! What tools that paint share: how a stroke is recorded and simplified, and the steps of the
//! keys that change the brush.

use rohditor_edit::ParameterRange;

use super::view::{Vec2, distance_to_segment};

/// One size step (a `[` or `]` press) scales the radius by this factor.
const RADIUS_STEP_FACTOR: f32 = 1.15;

/// One feather step (a `Shift+[` or `Shift+]` press).
const FEATHER_STEP: f32 = 0.05;

/// While recording, a point is added once the pointer is this far (as a fraction of the brush
/// radius) from the last one. The mask crate places its dabs a quarter radius apart, so
/// finer sampling would not change the painted result.
pub(super) const POINT_SPACING_PER_RADIUS: f64 = 0.25;

/// A finished stroke is simplified within this distance (as a fraction of the brush radius),
/// so sidecars stay small without visibly changing the stroke.
pub(super) const SIMPLIFY_TOLERANCE_PER_RADIUS: f64 = 0.1;

/// `radius` after `steps` size steps (negative ones shrink), within `range`. Steps are relative,
/// so they feel the same at any size.
pub(super) fn stepped_radius(radius: f32, steps: i32, range: ParameterRange) -> f32 {
    (radius * RADIUS_STEP_FACTOR.powi(steps)).clamp(range.minimum, range.maximum)
}

/// `feather` after `steps` feather steps (negative ones harden).
pub(super) fn stepped_feather(feather: f32, steps: i32) -> f32 {
    (feather + FEATHER_STEP * steps as f32).clamp(0.0, 1.0)
}

/// Indices of the points to keep (Ramer–Douglas–Peucker): the ends and every point that
/// sticks out more than `tolerance` from the chord of the points kept around it.
pub(super) fn simplify(points: &[Vec2], tolerance: f64) -> Vec<usize> {
    let count = points.len();
    if count < 3 {
        return (0..count).collect();
    }
    let mut keep = vec![false; count];
    keep[0] = true;
    keep[count - 1] = true;
    // An explicit stack: a stroke can have up to 200,000 points, too deep to recurse.
    let mut pending = vec![(0, count - 1)];
    while let Some((first, last)) = pending.pop() {
        let mut farthest = first;
        let mut farthest_distance = 0.0;
        for index in first + 1..last {
            let distance = distance_to_segment(points[index], points[first], points[last]);
            if distance > farthest_distance {
                farthest = index;
                farthest_distance = distance;
            }
        }
        if farthest_distance > tolerance {
            keep[farthest] = true;
            pending.push((first, farthest));
            pending.push((farthest, last));
        }
    }
    (0..count).filter(|index| keep[*index]).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_straight_run_collapses_to_its_ends() {
        let points: Vec<Vec2> = (0..50).map(|i| [f64::from(i) * 0.01, 0.2]).collect();
        assert_eq!(simplify(&points, 0.005), vec![0, 49]);
    }

    #[test]
    fn corners_beyond_the_tolerance_survive() {
        // An L: right along y = 0, then down along x = 0.5.
        let mut points: Vec<Vec2> = (0..=10).map(|i| [f64::from(i) * 0.05, 0.0]).collect();
        points.extend((1..=10).map(|i| [0.5, f64::from(i) * 0.05]));
        assert_eq!(simplify(&points, 0.01), vec![0, 10, 20]);
    }

    #[test]
    fn wobble_inside_the_tolerance_is_dropped() {
        let points: Vec<Vec2> = (0..20)
            .map(|i| [f64::from(i) * 0.02, if i % 2 == 0 { 0.0 } else { 0.004 }])
            .collect();
        assert_eq!(simplify(&points, 0.01), vec![0, 19]);
    }

    #[test]
    fn short_strokes_keep_every_point() {
        assert_eq!(simplify(&[], 0.1), Vec::<usize>::new());
        assert_eq!(simplify(&[[0.1, 0.1]], 0.1), vec![0]);
        assert_eq!(simplify(&[[0.1, 0.1], [0.1, 0.1]], 0.1), vec![0, 1]);
    }

    #[test]
    fn a_closed_loop_keeps_its_shape() {
        // First and last point coincide, so the chord is degenerate.
        let points: Vec<Vec2> = (0..=16)
            .map(|i| {
                let angle = f64::from(i) / 16.0 * std::f64::consts::TAU;
                [0.5 + 0.2 * angle.cos(), 0.5 + 0.2 * angle.sin()]
            })
            .collect();
        let kept = simplify(&points, 0.01);
        assert!(kept.len() > 8, "a loop must not collapse: {kept:?}");
        assert_eq!((kept[0], *kept.last().expect("non-empty")), (0, 16));
    }
}
