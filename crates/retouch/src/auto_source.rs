//! Choosing a source for a spot that was placed without one.

use rohditor_edit::{MaskPoint, RETOUCH_OFFSET_RANGE, RetouchSpot};
use rohditor_image::LinearRgbImage;

use crate::RetouchError;
use crate::spot::resolve;

/// Directions tried around the target, evenly spaced.
const DIRECTIONS: usize = 24;
/// Distances tried in each direction, as multiples of the shortest one at which the source no
/// longer overlaps the target.
const DISTANCES: [f32; 3] = [1.15, 1.6, 2.3];

/// The source offset for `spot` that fits its target best, or `None` when the target misses
/// the frame or has no surroundings in it to compare with. The spot's own offset is ignored.
///
/// Candidates lie in a ring of directions and distances around the target, close enough to
/// share its lighting and far enough not to overlap it; ones whose surroundings leave the frame
/// are only used when no other is left. Each is scored on values encoded with a square root,
/// so dark and bright areas weigh alike, by how well
///
/// * its surroundings match the target's surroundings in texture (with their means removed)
///   and in brightness, and
/// * its interior matches its own surroundings in mean and the target's surroundings in
///   contrast, which keeps another blemish out of the source.
///
/// The lowest score wins; ties go to the first candidate, so the choice is deterministic.
/// `is_cancelled` is checked once per candidate, so a large stroke on a full-size frame can be
/// stopped.
///
/// # Errors
/// [`RetouchError::Mask`] for a stroke that cannot be rasterized at this frame size, and
/// [`RetouchError::Cancelled`] once `is_cancelled` returns `true`.
pub fn auto_source(
    image: &LinearRgbImage<f32>,
    spot: &RetouchSpot,
    is_cancelled: &dyn Fn() -> bool,
) -> Result<Option<MaskPoint>, RetouchError> {
    let (width, height) = (image.width(), image.height());
    let Some(resolved) = resolve(spot, width, height)? else {
        return Ok(None);
    };
    let window = &resolved.window;
    let mut ring = Vec::new();
    let mut interior = Vec::new();
    for (row, y) in window.rows.clone().enumerate() {
        for (column, x) in window.columns.clone().enumerate() {
            if resolved.alpha[row * window.width() + column] == 0.0 {
                ring.push([x, y]);
            } else {
                interior.push([x, y]);
            }
        }
    }
    if ring.is_empty() {
        return Ok(None);
    }
    let sample = Sampler { image };
    let target: Vec<[f32; 3]> = ring.iter().map(|&p| sample.at(p, [0, 0])).collect();
    let target_stats = Stats::of(&target);

    let inside = |offset: [isize; 2]| {
        let fits = |range: &std::ops::Range<usize>, shift: isize, size: usize| {
            range.start.checked_add_signed(shift).is_some()
                && range
                    .end
                    .checked_add_signed(shift)
                    .is_some_and(|end| end <= size)
        };
        fits(&window.columns, offset[0], width) && fits(&window.rows, offset[1], height)
    };
    let candidates = candidates(resolved.extent);
    let usable: Vec<[isize; 2]> = if candidates.iter().any(|&o| inside(o)) {
        candidates.into_iter().filter(|&o| inside(o)).collect()
    } else {
        candidates
    };
    let mut best: Option<([isize; 2], f32)> = None;
    for offset in usable {
        if is_cancelled() {
            return Err(RetouchError::Cancelled);
        }
        let score = score(&sample, offset, &ring, &interior, &target, &target_stats);
        if best.is_none_or(|(_, lowest)| score < lowest) {
            best = Some((offset, score));
        }
    }
    let range = RETOUCH_OFFSET_RANGE;
    Ok(best.map(|([dx, dy], _)| MaskPoint {
        x: (dx as f32 / width as f32).clamp(range.minimum, range.maximum),
        y: (dy as f32 / height as f32).clamp(range.minimum, range.maximum),
    }))
}

/// Pixel offsets around a target of `extent` pixels; see [`DIRECTIONS`] and [`DISTANCES`].
fn candidates(extent: [f32; 2]) -> Vec<[isize; 2]> {
    let mut offsets = Vec::with_capacity(DIRECTIONS * DISTANCES.len());
    for direction in 0..DIRECTIONS {
        let angle = std::f32::consts::TAU * direction as f32 / DIRECTIONS as f32;
        let (sin, cos) = angle.sin_cos();
        // The source clears the target once it has moved a full extent along either axis.
        let clear = |extent: f32, step: f32| {
            if step.abs() > 1e-6 {
                extent / step.abs()
            } else {
                f32::INFINITY
            }
        };
        let shortest = clear(extent[0], cos).min(clear(extent[1], sin));
        for distance in DISTANCES {
            let reach = shortest * distance;
            offsets.push([
                (reach * cos).round() as isize,
                (reach * sin).round() as isize,
            ]);
        }
    }
    offsets
}

/// Reads square-root encoded pixels, clamped to the frame as the spots sample their source.
struct Sampler<'a> {
    image: &'a LinearRgbImage<f32>,
}

impl Sampler<'_> {
    fn at(&self, [x, y]: [usize; 2], [dx, dy]: [isize; 2]) -> [f32; 3] {
        let image = self.image;
        let x = x.saturating_add_signed(dx).min(image.width() - 1);
        let y = y.saturating_add_signed(dy).min(image.height() - 1);
        let start = y * image.row_stride() + 3 * x;
        std::array::from_fn(|ch| image.data()[start + ch].max(0.0).sqrt())
    }
}

/// Per-channel mean and standard deviation.
struct Stats {
    mean: [f32; 3],
    deviation: [f32; 3],
}

impl Stats {
    fn of(values: &[[f32; 3]]) -> Self {
        let count = values.len().max(1) as f32;
        let mean: [f32; 3] =
            std::array::from_fn(|ch| values.iter().map(|v| v[ch]).sum::<f32>() / count);
        let deviation = std::array::from_fn(|ch| {
            let variance = values
                .iter()
                .map(|v| (v[ch] - mean[ch]).powi(2))
                .sum::<f32>();
            (variance / count).sqrt()
        });
        Self { mean, deviation }
    }
}

/// How badly the source at `offset` fits; see [`auto_source`].
fn score(
    sample: &Sampler<'_>,
    offset: [isize; 2],
    ring: &[[usize; 2]],
    interior: &[[usize; 2]],
    target: &[[f32; 3]],
    target_stats: &Stats,
) -> f32 {
    let surroundings: Vec<[f32; 3]> = ring.iter().map(|&p| sample.at(p, offset)).collect();
    let around = Stats::of(&surroundings);
    let inner: Vec<[f32; 3]> = interior.iter().map(|&p| sample.at(p, offset)).collect();
    let inside = Stats::of(&inner);
    let squared = |a: [f32; 3], b: [f32; 3]| (0..3).map(|ch| (a[ch] - b[ch]).powi(2)).sum::<f32>();

    let texture = target
        .iter()
        .zip(&surroundings)
        .map(|(t, s)| {
            (0..3)
                .map(|ch| ((t[ch] - target_stats.mean[ch]) - (s[ch] - around.mean[ch])).powi(2))
                .sum::<f32>()
        })
        .sum::<f32>()
        / target.len() as f32;
    let brightness = squared(target_stats.mean, around.mean);
    let blemish = if inner.is_empty() {
        0.0
    } else {
        squared(inside.mean, around.mean) + squared(inside.deviation, target_stats.deviation)
    };
    texture + brightness + blemish
}

#[cfg(test)]
mod tests {
    use rohditor_edit::RetouchMode;

    use super::*;
    use crate::test_support::{image_from, spot};

    /// 60x40: a gently textured gray left half and strong stripes on the right.
    fn half_striped(x: usize, y: usize) -> [f32; 3] {
        if x < 30 {
            let texture = ((x * 7 + y * 13) % 5) as f32 * 0.004;
            [0.2 + texture, 0.25 + texture, 0.3 + texture]
        } else {
            let stripe = (x % 2) as f32 * 0.3;
            [0.2 + stripe, 0.25 + stripe, 0.3 + stripe]
        }
    }

    /// The pixel offset `auto_source` chose.
    fn chosen(image: &LinearRgbImage<f32>, target: &RetouchSpot) -> [isize; 2] {
        let offset = auto_source(image, target, &|| false).unwrap().unwrap();
        [
            (offset.x * image.width() as f32).round() as isize,
            (offset.y * image.height() as f32).round() as isize,
        ]
    }

    #[test]
    fn the_source_matches_the_surroundings_and_avoids_another_blemish() {
        // A dark dot of radius 2 px at (15, 20), a spot of radius 3 px over it.
        let dot = |x: usize, y: usize, cx: f32, cy: f32| {
            (x as f32 + 0.5 - cx).hypot(y as f32 + 0.5 - cy) < 2.0
        };
        let image = image_from(60, 40, |x, y| {
            if dot(x, y, 15.0, 20.0) {
                [0.01; 3]
            } else {
                half_striped(x, y)
            }
        });
        let target = spot(RetouchMode::Heal, (15.0 / 60.0, 20.0 / 40.0), 3.0 / 60.0);
        let [dx, dy] = chosen(&image, &target);
        // Clear of the target (6 px wide) and with its window (9..21 wide) on the gray side.
        assert!(dx.abs() >= 6 || dy.abs() >= 6, "{dx}, {dy}");
        assert!(21 + dx <= 30, "{dx}");

        // Put another dot where that source was: the next choice goes elsewhere.
        let (cx, cy) = (15.0 + dx as f32, 20.0 + dy as f32);
        let blemished = image_from(60, 40, |x, y| {
            if dot(x, y, 15.0, 20.0) || dot(x, y, cx, cy) {
                [0.01; 3]
            } else {
                half_striped(x, y)
            }
        });
        let [ex, ey] = chosen(&blemished, &target);
        assert_ne!([ex, ey], [dx, dy]);
        let (sx, sy) = (15.0 + ex as f32, 20.0 + ey as f32);
        assert!((sx - cx).hypot(sy - cy) > 5.0, "{ex}, {ey}");
        assert!(21 + ex <= 30, "{ex}");
    }

    #[test]
    fn a_spot_outside_the_frame_or_covering_it_has_no_source() {
        let image = image_from(20, 10, half_striped);
        let outside = spot(RetouchMode::Clone, (-0.5, 0.5), 0.05);
        assert_eq!(auto_source(&image, &outside, &|| false).unwrap(), None);
        // Larger than any valid spot, to leave no surroundings in the frame.
        let everything = spot(RetouchMode::Clone, (0.5, 0.5), 1.0);
        assert_eq!(auto_source(&image, &everything, &|| false).unwrap(), None);
    }

    #[test]
    fn a_cancelled_search_stops_with_an_error() {
        let image = image_from(60, 40, half_striped);
        let target = spot(RetouchMode::Heal, (15.0 / 60.0, 20.0 / 40.0), 3.0 / 60.0);
        let checks = std::cell::Cell::new(0);
        // Cancel on the third candidate, to show the check is made inside the search.
        let result = auto_source(&image, &target, &|| {
            checks.set(checks.get() + 1);
            checks.get() > 2
        });
        assert!(matches!(result, Err(RetouchError::Cancelled)));
        assert_eq!(checks.get(), 3);
    }

    #[test]
    fn candidates_clear_the_target_in_every_direction() {
        for [dx, dy] in candidates([6.0, 4.0]) {
            assert!(dx.abs() >= 6 || dy.abs() >= 4, "{dx}, {dy}");
        }
        assert_eq!(candidates([6.0, 4.0]).len(), DIRECTIONS * DISTANCES.len());
    }
}
