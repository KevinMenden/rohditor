//! Edge-aware refinement of a mask plane with a guided filter.
//!
//! A mask from a low-resolution model or a loose brush is soft where the photo has a sharp edge.
//! [`refine_alpha`] moves the alpha towards the edges of a guide image (the developed frame's
//! luminance) without touching it where the mask is flat.
//!
//! # Maths
//!
//! He et al.'s guided filter models the mask `p` as a locally linear function of the guide `I`:
//! in a window of `2r + 1` pixels, `p ≈ a * I + b` with `a = cov(I, p) / (var(I) + eps)`. Their
//! output `mean(a) * I + mean(b)` also *smooths* `p`, so a flat guide would blur the mask. Here
//! only the part that follows the guide is kept:
//!
//! ```text
//! q = p + strength * mean(a) * (I - mean(I))
//! ```
//!
//! Where the guide is flat, `I = mean(I)` and `q = p`. Where the mask is flat, `cov = 0`, so
//! `a = 0` and `q = p`. At a guide edge across which the mask changes, the term pushes the mask
//! up on the bright side and down on the dark side, which steepens it into the edge. `q` is
//! clamped to `0..=1`.
//!
//! The windows are box filters with the window clipped at the frame border, so the cost does not
//! depend on the radius.

use rayon::prelude::*;
use rohditor_edit::EdgeRefinement;

use crate::MaskFrame;

/// Regularizer on the guide variance, in squared units of the guide (`0..=1`). Edges weaker
/// than its square root (about 0.03 of the encoded luminance range) are treated as noise and
/// leave the mask alone.
const EPSILON: f32 = 1e-3;

/// Full-frame planes [`refine_alpha`] holds besides the two it is given (and the one it returns
/// reuses one of them), for the pipeline's working-set check.
pub const REFINE_SCRATCH_PLANES: usize = 5;

/// Refines `alpha` (`0..=1`, one value per pixel) towards the edges of `guide` (one value per
/// pixel, roughly `0..=1`, such as encoded luminance).
///
/// The radius is `refine.radius` in long-edge units of `frame`, so the same recipe refines a
/// preview and an export alike. Returns a new plane; with `refine.strength == 0` it is a copy.
///
/// # Panics
///
/// If `alpha` or `guide` does not hold `frame.width * frame.height` values.
#[must_use]
pub fn refine_alpha(
    alpha: &[f32],
    guide: &[f32],
    frame: MaskFrame,
    refine: &EdgeRefinement,
) -> Vec<f32> {
    let (width, height) = (frame.width, frame.height);
    assert_eq!(alpha.len(), width * height, "alpha must fill the frame");
    assert_eq!(guide.len(), width * height, "guide must fill the frame");
    if !refine.is_active() {
        return alpha.to_vec();
    }
    let radius = ((refine.radius * frame.long_edge()).round() as usize).max(1);
    let mut scratch = vec![0.0; alpha.len()];
    let mean = |plane: &mut Vec<f32>, scratch: &mut Vec<f32>| {
        box_mean(plane, scratch, width, height, radius);
    };

    let mut mean_guide = guide.to_vec();
    mean(&mut mean_guide, &mut scratch);
    let mut mean_alpha = alpha.to_vec();
    mean(&mut mean_alpha, &mut scratch);
    // var(I) = mean(I * I) - mean(I)^2, cov(I, p) = mean(I * p) - mean(I) * mean(p).
    let mut slope = products(guide, guide);
    mean(&mut slope, &mut scratch);
    let mut cross = products(guide, alpha);
    mean(&mut cross, &mut scratch);
    // `slope` becomes a = cov / (var + eps); `cross` is free afterwards and takes the output.
    for i in 0..slope.len() {
        let var = (slope[i] - mean_guide[i] * mean_guide[i]).max(0.0);
        let cov = cross[i] - mean_guide[i] * mean_alpha[i];
        slope[i] = cov / (var + EPSILON);
    }
    mean(&mut slope, &mut scratch);
    cross.par_iter_mut().enumerate().for_each(|(i, out)| {
        let snapped = alpha[i] + refine.strength * slope[i] * (guide[i] - mean_guide[i]);
        *out = snapped.clamp(0.0, 1.0);
    });
    cross
}

fn products(a: &[f32], b: &[f32]) -> Vec<f32> {
    a.par_iter().zip(b).map(|(a, b)| a * b).collect()
}

/// Replaces every value with the mean over the `(2r + 1)²` window around it, clipped at the
/// frame border. `scratch` must be as large as `plane`.
fn box_mean(plane: &mut [f32], scratch: &mut [f32], width: usize, height: usize, radius: usize) {
    plane
        .par_chunks_exact(width)
        .zip(scratch.par_chunks_exact_mut(width))
        .for_each(|(row, out)| row_means(row, out, radius));

    // Vertical pass: slide a window of row sums down the frame. Sums are kept in f64 so the
    // add/subtract cycle does not drift over thousands of rows.
    let mut sums = vec![0.0f64; width];
    let mut next_row = 0;
    for y in 0..height {
        let last = (y + radius).min(height - 1);
        while next_row <= last {
            add_row(&mut sums, &scratch[next_row * width..][..width], 1.0);
            next_row += 1;
        }
        if y > radius {
            add_row(
                &mut sums,
                &scratch[(y - radius - 1) * width..][..width],
                -1.0,
            );
        }
        let count = (last - y.saturating_sub(radius) + 1) as f64;
        for (out, sum) in plane[y * width..][..width].iter_mut().zip(&sums) {
            *out = (sum / count) as f32;
        }
    }
}

fn add_row(sums: &mut [f64], row: &[f32], sign: f64) {
    for (sum, value) in sums.iter_mut().zip(row) {
        *sum += sign * f64::from(*value);
    }
}

/// Mean over the window `x - radius..=x + radius` clipped to the row.
fn row_means(row: &[f32], out: &mut [f32], radius: usize) {
    let width = row.len();
    let mut sum = 0.0f64;
    let mut next = 0;
    for (x, out) in out.iter_mut().enumerate() {
        let last = (x + radius).min(width - 1);
        while next <= last {
            sum += f64::from(row[next]);
            next += 1;
        }
        if x > radius {
            sum -= f64::from(row[x - radius - 1]);
        }
        *out = (sum / (last - x.saturating_sub(radius) + 1) as f64) as f32;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const FRAME: MaskFrame = MaskFrame {
        width: 41,
        height: 17,
    };

    fn refinement(radius: f32, strength: f32) -> EdgeRefinement {
        EdgeRefinement { radius, strength }
    }

    /// A plane from `f(x, y)`.
    fn plane(frame: MaskFrame, f: impl Fn(usize, usize) -> f32) -> Vec<f32> {
        (0..frame.height)
            .flat_map(|y| (0..frame.width).map(move |x| (x, y)))
            .map(|(x, y)| f(x, y))
            .collect()
    }

    #[test]
    fn box_mean_matches_a_direct_window_average_at_the_border_too() {
        let source = plane(FRAME, |x, y| ((x * 7 + y * 13) % 11) as f32 / 10.0);
        let mut got = source.clone();
        box_mean(
            &mut got,
            &mut vec![0.0; source.len()],
            FRAME.width,
            FRAME.height,
            3,
        );
        for y in 0..FRAME.height {
            for x in 0..FRAME.width {
                let (mut sum, mut count) = (0.0, 0.0);
                for yy in y.saturating_sub(3)..=(y + 3).min(FRAME.height - 1) {
                    for xx in x.saturating_sub(3)..=(x + 3).min(FRAME.width - 1) {
                        sum += source[yy * FRAME.width + xx];
                        count += 1.0;
                    }
                }
                assert!(
                    (got[y * FRAME.width + x] - sum / count).abs() < 1e-5,
                    "({x}, {y})"
                );
            }
        }
    }

    #[test]
    fn a_flat_guide_leaves_the_mask_unchanged() {
        let alpha = plane(FRAME, |x, y| (x as f32 / 40.0 + y as f32 / 80.0).min(1.0));
        let guide = vec![0.4; alpha.len()];
        let refined = refine_alpha(&alpha, &guide, FRAME, &refinement(0.1, 1.0));
        for (got, want) in refined.iter().zip(&alpha) {
            assert!((got - want).abs() < 1e-5);
        }
    }

    #[test]
    fn a_flat_mask_is_left_alone_by_a_textured_guide() {
        let guide = plane(FRAME, |x, y| ((x * 5 + y * 3) % 7) as f32 / 7.0);
        for flat in [0.0, 0.6, 1.0] {
            let alpha = vec![flat; guide.len()];
            let refined = refine_alpha(&alpha, &guide, FRAME, &refinement(0.1, 1.0));
            assert!(refined.iter().all(|v| (v - flat).abs() < 1e-4), "{flat}");
        }
    }

    #[test]
    fn a_soft_mask_snaps_to_a_sharp_guide_edge() {
        // The photo has a hard edge at x = 20/21; the mask is a 12 px ramp centred 3 px to the
        // right of it, as a coarse model would produce.
        let guide = plane(FRAME, |x, _| if x < 21 { 0.2 } else { 0.8 });
        let alpha = plane(FRAME, |x, _| {
            ((x as f32 - 20.0 + 3.0) / 12.0 + 0.5).clamp(0.0, 1.0)
        });
        let refined = refine_alpha(&alpha, &guide, FRAME, &refinement(0.1, 1.0));
        let row = 8 * FRAME.width;
        let step = |plane: &[f32]| plane[row + 21] - plane[row + 20];
        assert!(step(&alpha) < 0.1);
        assert!(step(&refined) > 0.25, "{}", step(&refined));
        // Far from the edge the mask is as it was.
        assert!((refined[row] - alpha[row]).abs() < 1e-4);
        assert!((refined[row + 40] - alpha[row + 40]).abs() < 1e-4);
        assert!(refined.iter().all(|v| (0.0..=1.0).contains(v)));
    }

    #[test]
    fn strength_blends_between_the_mask_and_the_refined_mask() {
        let guide = plane(FRAME, |x, _| if x < 21 { 0.2 } else { 0.8 });
        let alpha = plane(FRAME, |x, _| (x as f32 / 40.0).clamp(0.0, 1.0));
        let off = refine_alpha(&alpha, &guide, FRAME, &refinement(0.1, 0.0));
        assert_eq!(off, alpha);
        let half = refine_alpha(&alpha, &guide, FRAME, &refinement(0.1, 0.5));
        let full = refine_alpha(&alpha, &guide, FRAME, &refinement(0.1, 1.0));
        let near = 8 * FRAME.width + 21;
        assert!((half[near] - alpha[near]).abs() > 0.01);
        assert!((half[near] - alpha[near]).abs() < (full[near] - alpha[near]).abs());
    }

    #[test]
    fn a_window_wider_than_the_frame_and_a_one_pixel_frame_do_not_panic() {
        let one = MaskFrame {
            width: 1,
            height: 1,
        };
        assert_eq!(
            refine_alpha(&[0.5], &[0.2], one, &refinement(0.05, 1.0)),
            vec![0.5]
        );
        let alpha = plane(FRAME, |x, _| x as f32 / 40.0);
        let guide = plane(FRAME, |x, _| if x < 20 { 0.0 } else { 1.0 });
        let refined = refine_alpha(&alpha, &guide, FRAME, &refinement(0.05, 1.0));
        assert!(refined.iter().all(|v| (0.0..=1.0).contains(v)));
    }
}
