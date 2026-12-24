//! One movement of the whole image between two frames: shift, rotation and a little scale.

use rayon::prelude::*;

use super::matching::{PairNoise, Shift, Tile};
use crate::noise::NoiseModel;
use crate::pyramid::{Image, Pyramid};
use crate::{IsCancelled, MergeError, checkpoint};

/// The first search covers shifts up to this fraction (1/8) of the long side.
const SEARCH_FRACTION: usize = 8;
/// Side of the tiles the movement is fitted to.
const TILE: usize = 32;
/// At most about this many tiles per row and per column.
const TILES_ACROSS: usize = 24;
/// Search radius around the prediction at the coarsest level, where rotation is still unknown,
/// and at the finer ones.
const COARSEST_RADIUS: i32 = 6;
const RADIUS: i32 = 2;
/// A tile counts if moving it one pixel from its match changes the difference by more than this
/// many standard deviations of the noise, in every direction.
const MIN_TEXTURE: f32 = 6.0;
/// Fewer tiles than this do not tell rotation from noise.
const MIN_TILES: usize = 8;
/// The first shift has to be better than none by this many standard deviations of the noise.
/// The luckiest of thousands of tried shifts reaches about four.
const MIN_WHOLE_GAIN: f32 = 8.0;
const FIT_ROUNDS: usize = 10;

/// Moves a position in the base to the same thing in another frame. Positions are in pixels of
/// pyramid level 0, measured from the image's center.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub(crate) struct Movement {
    shift: [f32; 2],
    /// Rotation (the sine of the angle) and the change in scale.
    turn: f32,
    scale: f32,
}

impl Movement {
    /// How far the thing at `position` moved.
    pub(crate) fn at(&self, [x, y]: [f32; 2]) -> [f32; 2] {
        [
            self.shift[0] + self.scale * x - self.turn * y,
            self.shift[1] + self.scale * y + self.turn * x,
        ]
    }

    /// How far the tile around (`x`, `y`) moved at `level` of `image`'s size, in whole pixels
    /// of that level.
    pub(super) fn at_level(&self, image: &Image, level: usize, x: f32, y: f32) -> Shift {
        let factor = (1_u32 << level) as f32;
        let center = [image.width() as f32 / 2.0, image.height() as f32 / 2.0];
        self.at([(x - center[0]) * factor, (y - center[1]) * factor])
            .map(|shift| (shift / factor).round() as i32)
    }
}

/// A textured tile: where it is and how far it moved, in level 0 pixels from the center.
#[derive(Debug, Clone, Copy)]
struct Match {
    position: [f32; 2],
    shift: [f32; 2],
}

pub(crate) fn find_movement(
    base: &Pyramid,
    other: &Pyramid,
    noise: &NoiseModel,
    is_cancelled: IsCancelled,
) -> Result<Movement, MergeError> {
    let coarsest = base.levels().len() - 1;
    let images = (&base.levels()[coarsest], &other.levels()[coarsest]);
    let shift = whole_shift(images, noise, coarsest);
    let mut movement = Movement {
        shift: shift.map(|shift| (shift << coarsest) as f32),
        ..Movement::default()
    };
    for level in (0..=coarsest).rev() {
        checkpoint(is_cancelled)?;
        // At the coarsest level the first fit finds the rotation, and the second starts from it.
        let radii: &[i32] = if level == coarsest {
            &[COARSEST_RADIUS, RADIUS]
        } else {
            &[RADIUS]
        };
        for &radius in radii {
            let images = (&base.levels()[level], &other.levels()[level]);
            let matches = match_tiles(images, movement, noise, level, radius);
            movement = fit(&matches, movement);
        }
    }
    Ok(movement)
}

/// The best shift of the whole image, tried at every pixel within reach. An image without
/// texture stays where it is, instead of going where the noise happens to match.
fn whole_shift((base, other): (&Image, &Image), noise: &NoiseModel, level: usize) -> Shift {
    let (width, height) = (base.width() as i32, base.height() as i32);
    let reach = (base.width().max(base.height()) / SEARCH_FRACTION) as i32;
    let reach = [reach.min(width / 2), reach.min(height / 2)];
    let difference = |[dx, dy]: Shift| {
        let columns = 0.max(-dx) as usize..width.min(width - dx) as usize;
        let mut sum = 0.0_f64;
        for y in 0.max(-dy)..height.min(height - dy) {
            let own = &base.data()[(y * width) as usize..][columns.clone()];
            let start = ((y + dy) * width + dx.max(0)) as usize;
            let moved = &other.data()[start..start + own.len()];
            let row: f32 = own.iter().zip(moved).map(|(a, b)| (a - b).powi(2)).sum();
            sum += f64::from(row);
        }
        sum / f64::from((width - dx.abs()) * (height - dy.abs()))
    };
    let best = (-reach[1]..=reach[1])
        .into_par_iter()
        .flat_map_iter(|dy| (-reach[0]..=reach[0]).map(move |dx| [dx, dy]))
        .map(|shift| (difference(shift), shift))
        .min_by(|a, b| a.0.total_cmp(&b.0));
    let mut pairs = PairNoise::default();
    for y in 0..base.height() {
        pairs.add_row(base, [0, y], other, [0, y], base.width());
    }
    let needed = MIN_WHOLE_GAIN * pairs.deviation(noise, level);
    match best {
        Some((least, shift)) if difference([0, 0]) - least > f64::from(needed) => shift,
        _ => [0, 0],
    }
}

/// Matches tiles spread over the image and keeps those with enough texture.
fn match_tiles(
    (base, other): (&Image, &Image),
    movement: Movement,
    noise: &NoiseModel,
    level: usize,
    radius: i32,
) -> Vec<Match> {
    let starts = |length: usize| {
        let step = TILE.max(length / TILES_ACROSS);
        (0..=length - TILE).step_by(step)
    };
    let tiles: Vec<(usize, usize)> = starts(base.height())
        .flat_map(|y| starts(base.width()).map(move |x| (x, y)))
        .collect();
    let factor = (1_u32 << level) as f32;
    tiles
        .into_par_iter()
        .filter_map(|(x, y)| {
            let tile = Tile {
                base,
                other,
                x: x as i32,
                y: y as i32,
                size: TILE,
            };
            let center = [x, y].map(|start| (start + TILE / 2) as f32);
            let predicted = movement.at_level(base, level, center[0], center[1]);
            let (shift, difference) = tile.search(predicted, radius);
            // At the rim of the search, the match may lie outside.
            if (0..2).any(|axis| (shift[axis] - predicted[axis]).abs() == radius) {
                return None;
            }
            let texture = MIN_TEXTURE * tile.difference_noise(shift, noise, level);
            let shift = subpixel(&tile, shift, difference, texture)?;
            Some(Match {
                position: [
                    (center[0] - base.width() as f32 / 2.0) * factor,
                    (center[1] - base.height() as f32 / 2.0) * factor,
                ],
                shift: shift.map(|shift| shift * factor),
            })
        })
        .collect()
}

/// Refines a match to a fraction of a pixel with a parabola through its neighbors. `None` when
/// they are not worse than the match by `texture` along an axis.
fn subpixel(tile: &Tile, shift: Shift, difference: f32, texture: f32) -> Option<[f32; 2]> {
    let mut refined = [0.0; 2];
    for axis in 0..2 {
        let beside = |step: i32| {
            let mut shift = shift;
            shift[axis] += step;
            tile.difference(shift) - difference
        };
        let (before, after) = (beside(-1), beside(1));
        let curvature = before + after;
        if curvature <= 2.0 * texture {
            return None;
        }
        refined[axis] = shift[axis] as f32 + 0.5 * (before - after) / curvature;
    }
    Some(refined)
}

/// The movement most `matches` agree on, by least squares that gives tiles far from the common
/// movement (something moved there) less and less weight. `start` is kept when there are too
/// few matches.
fn fit(matches: &[Match], start: Movement) -> Movement {
    if matches.len() < MIN_TILES {
        return start;
    }
    let mut movement = median_shift(matches, start);
    for _ in 0..FIT_ROUNDS {
        let distances: Vec<f32> = matches
            .iter()
            .map(|m| {
                let expected = movement.at(m.position);
                (m.shift[0] - expected[0]).hypot(m.shift[1] - expected[1])
            })
            .collect();
        // Half of the tiles are closer than this. The floor keeps exact matches in.
        let typical = median(distances.clone()).max(0.05);
        let weights: Vec<f64> = distances
            .iter()
            .map(|distance| {
                let far = (distance / (4.0 * typical)).min(1.0);
                f64::from((1.0 - far * far).powi(2))
            })
            .collect();
        movement = weighted_fit(matches, &weights);
    }
    movement
}

/// `start` with its shift moved to the median of `matches`.
fn median_shift(matches: &[Match], start: Movement) -> Movement {
    let offset = |axis: usize| {
        median(
            matches
                .iter()
                .map(|m| m.shift[axis] - start.at(m.position)[axis])
                .collect(),
        )
    };
    Movement {
        shift: [start.shift[0] + offset(0), start.shift[1] + offset(1)],
        ..start
    }
}

fn weighted_fit(matches: &[Match], weights: &[f64]) -> Movement {
    let mean = |value: &dyn Fn(&Match) -> f32| {
        let sum: f64 = matches
            .iter()
            .zip(weights)
            .map(|(m, weight)| weight * f64::from(value(m)))
            .sum();
        sum / weights.iter().sum::<f64>()
    };
    let position = [0, 1].map(|axis| mean(&|m| m.position[axis]));
    let shift = [0, 1].map(|axis| mean(&|m| m.shift[axis]));
    let (mut turn, mut scale, mut spread) = (0.0, 0.0, 0.0);
    for (m, weight) in matches.iter().zip(weights) {
        let [x, y] = [0, 1].map(|axis| f64::from(m.position[axis]) - position[axis]);
        let [dx, dy] = [0, 1].map(|axis| f64::from(m.shift[axis]) - shift[axis]);
        turn += weight * (x * dy - y * dx);
        scale += weight * (x * dx + y * dy);
        spread += weight * (x * x + y * y);
    }
    // Tiles that all lie in one place say nothing about rotation.
    let spread = spread.max(f64::EPSILON);
    let (turn, scale) = (turn / spread, scale / spread);
    Movement {
        shift: [
            (shift[0] - scale * position[0] + turn * position[1]) as f32,
            (shift[1] - scale * position[1] - turn * position[0]) as f32,
        ],
        turn: turn as f32,
        scale: scale as f32,
    }
}

fn median(mut values: Vec<f32>) -> f32 {
    let middle = values.len() / 2;
    *values.select_nth_unstable_by(middle, f32::total_cmp).1
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_fit_ignores_tiles_that_moved_on_their_own() {
        let truth = Movement {
            shift: [3.5, -7.25],
            turn: 0.01,
            scale: -0.002,
        };
        let matches: Vec<Match> = (0..200)
            .map(|i| {
                let position = [
                    (i % 20) as f32 * 40.0 - 380.0,
                    (i / 20) as f32 * 50.0 - 225.0,
                ];
                let mut shift = truth.at(position);
                // A quarter of the frame moved together.
                if i % 20 < 5 {
                    shift[0] += 9.0;
                }
                Match { position, shift }
            })
            .collect();

        let found = fit(&matches, Movement::default());

        assert!((found.turn - truth.turn).abs() < 1e-4, "{found:?}");
        assert!((found.scale - truth.scale).abs() < 1e-4, "{found:?}");
        assert!((found.shift[0] - 3.5).abs() < 0.05, "{found:?}");
        assert!((found.shift[1] + 7.25).abs() < 0.05, "{found:?}");
    }

    #[test]
    fn too_few_tiles_keep_the_movement() {
        let start = Movement {
            shift: [1.0, 2.0],
            ..Movement::default()
        };
        let lone = Match {
            position: [0.0, 0.0],
            shift: [90.0, 90.0],
        };
        assert_eq!(fit(&[lone; 3], start), start);
    }
}
