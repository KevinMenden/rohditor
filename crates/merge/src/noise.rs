//! How much two frames of the same thing differ by noise alone.
//!
//! The noise is measured on the base: what is left of its flattest tiles after a filter that
//! removes everything smooth. Too high a value would let frames that do not match be averaged, so
//! the measurement must hold for photos that are texture nearly everywhere. The estimate for
//! noise reduction (`estimate_noise` in `rohditor-detail`) reads the flattest quarter of a photo
//! and says when that was texture; it gives up to 20 times the noise then. This one reads the
//! flattest fiftieth, and trusts the darkest and brightest areas only as far as they agree on the
//! lowest noise.

use rayon::prelude::*;

use crate::pyramid::Image;
use crate::site_planes::{SitePlanes, is_clipped};
use crate::{IsCancelled, MergeError, checkpoint};

const TILE: usize = 16;
/// Tiles are sorted into this many groups of similar brightness, or fewer in a small photo.
const GROUPS: usize = 16;
const MIN_TILES_PER_GROUP: usize = 50;
/// One in this many tiles of a group is read: the flattest ones.
const FLATTEST: usize = 50;
/// The mean filtered variance of those tiles in pure noise, as a fraction of the noise variance:
/// the flattest tiles are also those that happen to have the least noise.
const FLATTEST_VARIANCE: f32 = 0.66;
/// How much a group above the fitted line counts against one below it. Texture only ever adds.
const WEIGHT_ABOVE: f64 = 0.1;
const FIT_ROUNDS: usize = 10;

/// The noise variance at brightness `x` (0 is black, 1 is white): `slope * x + floor`. The slope
/// is the noise of the light itself, the floor that of the camera.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub(crate) struct NoiseModel {
    slope: f32,
    floor: f32,
}

impl NoiseModel {
    pub(crate) fn variance(&self, brightness: f32) -> f32 {
        self.slope * brightness.max(0.0) + self.floor
    }

    /// The noise of a frame whose exposure is `exposure` times that of this one, of which `iso`
    /// is due to its ISO, once its samples were divided by `exposure`.
    pub(crate) fn exposed(&self, exposure: f32, iso: f32) -> Self {
        // Amplifying by the ISO multiplies the noise of the light by it once more than the light
        // itself, and that of the camera at most twice.
        Self {
            slope: self.slope * iso / exposure,
            floor: self.floor * (iso / exposure).powi(2),
        }
    }

    /// The mean of the noise of two frames.
    pub(crate) fn mean(&self, other: &Self) -> Self {
        Self {
            slope: 0.5 * (self.slope + other.slope),
            floor: 0.5 * (self.floor + other.floor),
        }
    }
}

/// The noise of a burst, measured on its base.
pub(crate) struct BurstNoise {
    /// Per site plane.
    pub(crate) sites: [NoiseModel; 4],
    /// Of the brightness image at pyramid level 0. Each further level has a quarter of its
    /// variance.
    pub(crate) brightness: NoiseModel,
}

impl BurstNoise {
    pub(crate) fn measure(
        base: &SitePlanes,
        brightness: &Image,
        is_cancelled: IsCancelled,
    ) -> Result<Self, MergeError> {
        let (width, height) = (base.width(), base.height());
        let mut sites = [NoiseModel::default(); 4];
        for (site, model) in sites.iter_mut().enumerate() {
            checkpoint(is_cancelled)?;
            *model = measure(width, height, |y| base.row(site, 0, y, width).collect());
        }
        checkpoint(is_cancelled)?;
        Ok(Self {
            sites,
            brightness: measure(width, height, |y| brightness.row(y).to_vec()),
        })
    }
}

#[derive(Debug, Clone, Copy)]
struct Tile {
    brightness: f32,
    /// Of the filtered samples.
    variance: f32,
}

/// The noise of an image whose rows are given by `row`.
fn measure(width: usize, height: usize, row: impl Fn(usize) -> Vec<f32> + Sync) -> NoiseModel {
    let highest = (0..height)
        .into_par_iter()
        .map(|y| row(y).into_iter().fold(f32::MIN, f32::max))
        .reduce(|| f32::MIN, f32::max);
    let mut tiles: Vec<Tile> = (1..height.saturating_sub(TILE))
        .into_par_iter()
        .step_by(TILE)
        .flat_map_iter(|top| {
            // One more row on each side for the filter.
            let rows: Vec<Vec<f32>> = (top - 1..=top + TILE).map(&row).collect();
            let lefts = (1..width.saturating_sub(TILE)).step_by(TILE);
            lefts.filter_map(move |left| tile(&rows, left, highest))
        })
        .collect();
    if tiles.is_empty() {
        // Nothing but clipped or even tiles, which have nothing to merge.
        return NoiseModel::default();
    }
    tiles.sort_by(|a, b| a.brightness.total_cmp(&b.brightness));
    let groups = (tiles.len() / MIN_TILES_PER_GROUP).clamp(1, GROUPS);
    let group_size = tiles.len().div_ceil(groups);
    let points: Vec<Tile> = tiles.chunks_mut(group_size).map(flattest).collect();
    lower_line(&points)
}

/// Measures the tile whose samples start at `left` in the second of `rows`. `None` if it does not
/// show the noise: it reaches clipped samples or is exactly even. Some sensors clip a little below
/// the white level, so the `highest` sample of the image counts as clipped too.
fn tile(rows: &[Vec<f32>], left: usize, highest: f32) -> Option<Tile> {
    let (mut sum, mut squares) = (0.0, 0.0);
    for y in 1..=TILE {
        let [above, own, below] = [y - 1, y, y + 1].map(|y| &rows[y][left - 1..=left + TILE]);
        for x in 1..=TILE {
            if is_clipped(own[x]) || own[x] >= highest {
                return None;
            }
            // The second difference along both axes. It is 0 for any straight edge along an axis
            // and any even gradient. The 36 keeps the variance of white noise.
            let corners = above[x - 1] + above[x + 1] + below[x - 1] + below[x + 1];
            let sides = above[x] + below[x] + own[x - 1] + own[x + 1];
            let filtered = 4.0 * own[x] - 2.0 * sides + corners;
            squares += filtered * filtered / 36.0;
            sum += own[x];
        }
    }
    if squares == 0.0 {
        return None;
    }
    let samples = (TILE * TILE) as f32;
    Some(Tile {
        brightness: sum / samples,
        variance: squares / samples,
    })
}

/// The noise variance of a group of tiles, from its flattest ones and at their brightness.
fn flattest(group: &mut [Tile]) -> Tile {
    let count = (group.len() / FLATTEST).max(1);
    group.select_nth_unstable_by(count - 1, |a, b| a.variance.total_cmp(&b.variance));
    let mean =
        |value: fn(&Tile) -> f32| group[..count].iter().map(value).sum::<f32>() / count as f32;
    Tile {
        brightness: mean(|tile| tile.brightness),
        variance: mean(|tile| tile.variance) / FLATTEST_VARIANCE,
    }
}

/// The line along the lower edge of `points`, by least squares of the relative error in which
/// points above the line hardly count.
fn lower_line(points: &[Tile]) -> NoiseModel {
    let mut line = NoiseModel::default();
    for round in 0..FIT_ROUNDS {
        let [mut n, mut sx, mut sy, mut sxx, mut sxy] = [0.0_f64; 5];
        for point in points {
            let is_above = round > 0 && point.variance > line.variance(point.brightness);
            let (x, y) = (f64::from(point.brightness), f64::from(point.variance));
            let weight = if is_above { WEIGHT_ABOVE } else { 1.0 } / (y * y);
            n += weight;
            sx += weight * x;
            sy += weight * y;
            sxx += weight * x * x;
            sxy += weight * x * y;
        }
        let determinant = n * sxx - sx * sx;
        let slope = if determinant > 1e-9 * n * sxx {
            ((n * sxy - sx * sy) / determinant).max(0.0)
        } else {
            0.0
        };
        let floor = (sy - slope * sx) / n;
        line = if floor >= 0.0 {
            NoiseModel {
                slope: slope as f32,
                floor: floor as f32,
            }
        } else {
            // The best line through black.
            NoiseModel {
                slope: (sxy / sxx) as f32,
                floor: 0.0,
            }
        };
    }
    line
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::Gauss;

    const SIDE: usize = 800;

    /// A ramp from black to 0.9 with noise. Where `is_textured` holds for the position, it also
    /// carries a pattern that is much stronger than the noise.
    fn noise_of_ramp(
        slope: f32,
        floor: f32,
        is_textured: impl Fn(usize, usize) -> bool,
    ) -> NoiseModel {
        let mut gauss = Gauss(11);
        let samples: Vec<f32> = (0..SIDE * SIDE)
            .map(|i| {
                let (x, y) = (i % SIDE, i / SIDE);
                let light = 0.9 * x as f32 / SIDE as f32;
                let texture = if is_textured(x, y) && (x / 3 + y / 3) % 2 == 0 {
                    0.05
                } else {
                    0.0
                };
                light + texture + (slope * light + floor).sqrt() * gauss.next()
            })
            .collect();
        measure(SIDE, SIDE, |y| samples[y * SIDE..][..SIDE].to_vec())
    }

    fn assert_close(found: NoiseModel, slope: f32, floor: f32) {
        for brightness in [0.05, 0.2, 0.8] {
            let ratio = found.variance(brightness) / (slope * brightness + floor);
            assert!((0.8..1.25).contains(&ratio), "{brightness}: {ratio}");
        }
    }

    #[test]
    fn the_noise_of_a_smooth_image_is_found() {
        for (slope, floor) in [(5e-5, 1e-6), (2e-3, 1e-5), (5e-3, 1e-3), (0.0, 1e-4)] {
            assert_close(noise_of_ramp(slope, floor, |_, _| false), slope, floor);
        }
    }

    #[test]
    fn texture_does_not_count_as_noise() {
        // Only a tenth of the image is smooth.
        let found = noise_of_ramp(2e-4, 1e-6, |_, y| y > SIDE / 10);
        assert_close(found, 2e-4, 1e-6);
        // A quarter of the brightness range is textured everywhere.
        let found = noise_of_ramp(2e-4, 1e-6, |x, _| (300..500).contains(&x));
        assert_close(found, 2e-4, 1e-6);
    }

    #[test]
    fn a_sensor_that_clips_below_white_does_not_hide_the_noise() {
        let (slope, floor) = (2e-3_f32, 1e-5_f32);
        for clip in [0.95, 0.7] {
            let mut gauss = Gauss(11);
            let samples: Vec<f32> = (0..SIDE * SIDE)
                .map(|i| {
                    // The right part of the ramp is clipped.
                    let light = 1.5 * (i % SIDE) as f32 / SIDE as f32;
                    (light + (slope * light + floor).sqrt() * gauss.next()).min(clip)
                })
                .collect();
            let found = measure(SIDE, SIDE, |y| samples[y * SIDE..][..SIDE].to_vec());
            assert_close(found, slope, floor);
        }
    }

    #[test]
    fn an_even_image_has_no_noise() {
        let found = measure(64, 64, |_| vec![0.25; 64]);
        assert!(found.variance(0.5) < 1e-12, "{found:?}");
    }
}
