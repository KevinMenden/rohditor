//! Green coverage: tells a green fringe from a green object.
//!
//! The green fringe hue range overlaps ordinary foliage, and a leaf against a
//! dark ground is green right up to a strong edge, exactly where a fringe
//! would be. What differs is the width: a fringe is a band of 1-3 pixels along
//! the edge, while an object stays green across it. So the share of green
//! pixels in a window around each pixel (its coverage) scales the green
//! correction: full for a thin band, none once the green fills a fringe's
//! width several times over.

use crate::{CancellationCheck, DetailError, Plane, for_each_row};

/// The coverage window is `(2 * COVERAGE_RADIUS + 1)` pixels square (15x15).
pub const COVERAGE_RADIUS: usize = 7;
/// Coverage at or below which green is corrected fully: a straight 3 px
/// fringe covers 3/15 = 0.2 of the window.
pub const FRINGE_COVERAGE: f32 = 0.25;
/// Coverage at or above which green is left alone: a 6 px wide band (or the
/// border of a larger object, about half the window) is an object.
pub const OBJECT_COVERAGE: f32 = 0.4;

/// Share of the window around each pixel that is green, weighted by how green
/// (hue and saturation) each pixel is. `green` gives that membership in
/// `[0, 1]` for one pixel of row `y`.
pub(super) fn green_coverage(
    width: usize,
    height: usize,
    green: impl Fn(usize, &mut [f32]) + Sync,
    cancellation: &dyn CancellationCheck,
) -> Result<Plane, DetailError> {
    let mut membership = Plane::filled(width, height, 0.0)?;
    for_each_row(membership.data_mut(), width, cancellation, green)?;
    box_mean(membership, COVERAGE_RADIUS, cancellation)
}

/// How much of the green correction applies at `coverage`: 1 for a fringe, 0
/// for an object, smooth in between.
pub(super) fn fringe_share(coverage: f32) -> f32 {
    let t = ((coverage - FRINGE_COVERAGE) / (OBJECT_COVERAGE - FRINGE_COVERAGE)).clamp(0.0, 1.0);
    1.0 - t * t * (3.0 - 2.0 * t)
}

/// Mean over the `(2 * radius + 1)` square around each pixel; borders repeat
/// the edge pixel. Sums run in the same order as `defringe.wgsl` (centre, then
/// each distance left before right), so CPU and GPU round alike. Consumes
/// `plane` so at most two planes of this size are alive at once.
fn box_mean(
    plane: Plane,
    radius: usize,
    cancellation: &dyn CancellationCheck,
) -> Result<Plane, DetailError> {
    let (w, h) = (plane.width(), plane.height());
    let mut horizontal = Plane::filled(w, h, 0.0)?;
    for_each_row(horizontal.data_mut(), w, cancellation, |y, row| {
        let line = &plane.data()[y * w..(y + 1) * w];
        for (x, out) in row.iter_mut().enumerate() {
            let mut sum = line[x];
            for k in 1..=radius {
                sum += line[x.saturating_sub(k)];
                sum += line[(x + k).min(w - 1)];
            }
            *out = sum;
        }
    })?;
    drop(plane);
    let area = ((2 * radius + 1) * (2 * radius + 1)) as f32;
    let mut out = Plane::filled(w, h, 0.0)?;
    let src = horizontal.data();
    for_each_row(out.data_mut(), w, cancellation, |y, row| {
        let line = |r: usize| &src[r * w..(r + 1) * w];
        for (x, out) in row.iter_mut().enumerate() {
            let mut sum = line(y)[x];
            for k in 1..=radius {
                sum += line(y.saturating_sub(k))[x];
                sum += line((y + k).min(h - 1))[x];
            }
            *out = sum / area;
        }
    })?;
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::NeverCancelled;

    #[test]
    fn coverage_is_the_green_share_of_the_window() {
        // A vertical band 3 px wide in a 40x20 plane.
        let band = |x: usize| (10..13).contains(&x);
        let coverage = green_coverage(
            40,
            20,
            |_, row| {
                for (x, v) in row.iter_mut().enumerate() {
                    *v = f32::from(band(x));
                }
            },
            &NeverCancelled,
        )
        .unwrap();
        assert!((coverage.get(11, 10) - 3.0 / 15.0).abs() < 1e-6);
        // The window of x = 4 ends at x = 11, inside the band.
        assert!((coverage.get(4, 10) - 2.0 / 15.0).abs() < 1e-6);
        assert_eq!(coverage.get(30, 10), 0.0);
        // Borders repeat the edge pixel: the top row sees the same columns.
        assert!((coverage.get(11, 0) - 3.0 / 15.0).abs() < 1e-6);
    }

    #[test]
    fn coverage_matches_a_direct_window_mean_in_two_dimensions() {
        // Non-square plane with an off-centre, non-square patch, so a swapped
        // axis or a width/height mix-up changes the result.
        let (w, h) = (37, 23);
        let value = |x: usize, y: usize| {
            if (5..9).contains(&x) && (3..14).contains(&y) {
                1.0
            } else if (20..31).contains(&x) && (15..18).contains(&y) {
                0.5
            } else {
                0.0
            }
        };
        let coverage = green_coverage(
            w,
            h,
            |y, row| {
                for (x, v) in row.iter_mut().enumerate() {
                    *v = value(x, y);
                }
            },
            &NeverCancelled,
        )
        .unwrap();
        let r = COVERAGE_RADIUS as isize;
        for y in 0..h {
            for x in 0..w {
                let mut sum = 0.0;
                for dy in -r..=r {
                    for dx in -r..=r {
                        let cx = (x as isize + dx).clamp(0, w as isize - 1) as usize;
                        let cy = (y as isize + dy).clamp(0, h as isize - 1) as usize;
                        sum += value(cx, cy);
                    }
                }
                let expected = sum / ((2 * r + 1) * (2 * r + 1)) as f32;
                assert!((coverage.get(x, y) - expected).abs() < 1e-5, "({x},{y})");
            }
        }
    }

    #[test]
    fn fringes_get_the_full_correction_and_objects_none() {
        assert_eq!(fringe_share(0.0), 1.0);
        assert_eq!(fringe_share(3.0 / 15.0), 1.0);
        assert_eq!(fringe_share(FRINGE_COVERAGE), 1.0);
        assert_eq!(fringe_share(OBJECT_COVERAGE), 0.0);
        assert_eq!(fringe_share(0.5), 0.0);
        let mid = fringe_share((FRINGE_COVERAGE + OBJECT_COVERAGE) / 2.0);
        assert!((mid - 0.5).abs() < 1e-6);
    }
}
