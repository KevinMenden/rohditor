//! How much two frames of the same thing differ by noise alone.
//!
//! The noise is measured on the base: what is left of its flattest tiles after a filter that
//! removes everything smooth. The other frames of a bracket stand in for a base that clips nearly
//! everywhere. Too high a value would let frames that do not match be averaged, so the
//! measurement must hold for photos that are texture nearly everywhere. The estimate for noise
//! reduction (`estimate_noise` in `rohditor-detail`) reads the flattest quarter of a photo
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
/// Fewer tiles than this, two groups, do not show how the noise grows with the light.
const MIN_TILES: usize = 2 * MIN_TILES_PER_GROUP;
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

    /// The same noise at every brightness.
    #[cfg(test)]
    pub(crate) fn even(floor: f32) -> Self {
        Self { slope: 0.0, floor }
    }

    /// The noise of the mean of the four sites of a block.
    fn of_mean(sites: &[Self; 4]) -> Self {
        let sum = |value: fn(&Self) -> f32| sites.iter().map(value).sum::<f32>();
        Self {
            slope: sum(|site| site.slope) / 16.0,
            floor: sum(|site| site.floor) / 16.0,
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

/// The noise of a burst or bracket on the scale of its base.
#[derive(Clone)]
pub(crate) struct BurstNoise {
    /// Per site plane.
    pub(crate) sites: [NoiseModel; 4],
    /// Of the brightness image at pyramid level 0. Each further level has a quarter of its
    /// variance.
    pub(crate) brightness: NoiseModel,
    /// How many tiles each site plane was measured on.
    tiles: [usize; 4],
    /// Whether the brightness image had enough tiles of its own.
    is_brightness_measured: bool,
}

impl BurstNoise {
    pub(crate) fn measure(
        base: &SitePlanes,
        brightness: &Image,
        is_cancelled: IsCancelled,
    ) -> Result<Self, MergeError> {
        let (width, height) = (base.width(), base.height());
        let mut sites = [NoiseModel::default(); 4];
        let mut tiles = [0; 4];
        for site in 0..4 {
            checkpoint(is_cancelled)?;
            (sites[site], tiles[site]) = measure_site(base, site);
        }
        checkpoint(is_cancelled)?;
        let (brightness, brightness_tiles) = measure(width, height, |y| brightness.row(y).to_vec());
        Ok(Self {
            sites,
            brightness,
            tiles,
            is_brightness_measured: brightness_tiles >= MIN_TILES,
        })
    }

    /// Measures on `frame` what the base has too few tiles for, as when it clips nearly
    /// everywhere. `frame` is on the scale of the base, and its ISO is `iso` times that of the
    /// base.
    pub(crate) fn complete(
        &mut self,
        frame: &SitePlanes,
        iso: f32,
        is_cancelled: IsCancelled,
    ) -> Result<(), MergeError> {
        for site in 0..4 {
            if self.tiles[site] >= MIN_TILES {
                continue;
            }
            checkpoint(is_cancelled)?;
            let (noise, tiles) = measure_site(frame, site);
            if tiles > self.tiles[site] {
                // The same sample has the same noise at any exposure time and aperture, so only
                // the ISO makes a difference.
                self.sites[site] = noise.exposed(1.0, 1.0 / iso);
                self.tiles[site] = tiles;
            }
        }
        // The sites of one sensor hardly differ, so one that has no tiles at all takes the noise
        // of the one with the most.
        let best = (0..4).max_by_key(|site| self.tiles[*site]).unwrap_or(0);
        for site in 0..4 {
            if self.tiles[site] == 0 {
                self.sites[site] = self.sites[best];
            }
        }
        if !self.is_brightness_measured {
            self.brightness = NoiseModel::of_mean(&self.sites);
        }
        Ok(())
    }
}

fn measure_site(planes: &SitePlanes, site: usize) -> (NoiseModel, usize) {
    let width = planes.width();
    measure(width, planes.height(), |y| {
        planes.row(site, 0, y, width).collect()
    })
}

#[derive(Debug, Clone, Copy)]
struct Tile {
    brightness: f32,
    /// Of the filtered samples.
    variance: f32,
}

/// The noise of an image whose rows are given by `row`, and the number of tiles that show it.
fn measure(
    width: usize,
    height: usize,
    row: impl Fn(usize) -> Vec<f32> + Sync,
) -> (NoiseModel, usize) {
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
        return (NoiseModel::default(), 0);
    }
    tiles.sort_by(|a, b| a.brightness.total_cmp(&b.brightness));
    let groups = (tiles.len() / MIN_TILES_PER_GROUP).clamp(1, GROUPS);
    let group_size = tiles.len().div_ceil(groups);
    let points: Vec<Tile> = tiles.chunks_mut(group_size).map(flattest).collect();
    (lower_line(&points), tiles.len())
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
        // Points of one brightness do not tell the slope from the floor. It is then all taken for
        // the noise of the light, which is most of it except in the shadows.
        let is_known = determinant > 1e-9 * n * sxx;
        let slope = if is_known {
            ((n * sxy - sx * sy) / determinant).max(0.0)
        } else {
            0.0
        };
        let floor = (sy - slope * sx) / n;
        line = if (is_known && floor >= 0.0) || sxy <= 0.0 {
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
    use crate::pyramid::Pyramid;
    use crate::test_support::{Gauss, Scene};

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
        measure(SIDE, SIDE, |y| samples[y * SIDE..][..SIDE].to_vec()).0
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
            let (found, _) = measure(SIDE, SIDE, |y| samples[y * SIDE..][..SIDE].to_vec());
            assert_close(found, slope, floor);
        }
    }

    #[test]
    fn an_even_image_has_no_noise() {
        let (found, _) = measure(64, 64, |_| vec![0.25; 64]);
        assert!(found.variance(0.5) < 1e-12, "{found:?}");
    }

    #[test]
    fn a_clipped_base_takes_its_noise_from_another_frame() {
        let never = || false;
        let photo = |light: f32| {
            let scene = Scene {
                light,
                noise: 0.02,
                ..Scene::default()
            };
            scene.frame(900, 640)
        };
        let measure = |planes: &SitePlanes| {
            let pyramid = Pyramid::with_ceiling(planes, 1.0, 0.9, &never).unwrap();
            BurstNoise::measure(planes, &pyramid.levels()[0], &never).unwrap()
        };
        // Everything clips in the base.
        let (base, frame) = (photo(40.0), photo(1.0));
        let planes = SitePlanes::new(&base).unwrap();
        let frame = SitePlanes::new(&frame).unwrap().scaled_like(&planes);
        let mut noise = measure(&planes);
        assert_eq!(noise.sites, [NoiseModel::default(); 4]);

        // The other frame has twice the ISO of the base.
        noise.complete(&frame, 2.0, &never).unwrap();

        let own = measure(&frame);
        for (found, own) in noise.sites.iter().zip(own.sites) {
            assert!(own.slope > 0.0);
            assert_eq!(
                (found.slope, found.floor),
                (own.slope / 2.0, own.floor / 4.0)
            );
        }
        // The mean of four samples has a quarter of their noise.
        let mean = noise
            .sites
            .map(|site| site.variance(0.4))
            .iter()
            .sum::<f32>()
            / 4.0;
        let ratio = noise.brightness.variance(0.4) / mean;
        assert!((ratio - 0.25).abs() < 1e-3, "{ratio}");
    }

    #[test]
    fn a_measured_base_keeps_its_noise() {
        let never = || false;
        let [base, frame] = [0.02, 0.1].map(|noise| {
            let scene = Scene {
                noise,
                ..Scene::default()
            };
            scene.frame(900, 640)
        });
        let planes = SitePlanes::new(&base).unwrap();
        let pyramid = Pyramid::new(&planes, &never).unwrap();
        let mut noise = BurstNoise::measure(&planes, &pyramid.levels()[0], &never).unwrap();
        let (sites, brightness) = (noise.sites, noise.brightness);

        let frame = SitePlanes::new(&frame).unwrap();
        noise.complete(&frame, 1.0, &never).unwrap();

        assert_eq!((noise.sites, noise.brightness), (sites, brightness));
    }

    #[test]
    fn a_site_that_clips_in_every_frame_takes_the_noise_of_another() {
        let never = || false;
        let scene = Scene {
            noise: 0.02,
            ..Scene::default()
        };
        let mut frame = scene.frame(900, 640);
        // Site 1 clips everywhere.
        let white = frame.info.white_levels[0] as u16;
        frame.mosaic = (frame.mosaic.iter().enumerate())
            .map(|(i, sample)| {
                let (x, y) = (i % 900, i / 900);
                if (x % 2, y % 2) == (1, 0) {
                    white
                } else {
                    *sample
                }
            })
            .collect();
        let planes = SitePlanes::new(&frame).unwrap();
        let pyramid = Pyramid::new(&planes, &never).unwrap();
        let mut noise = BurstNoise::measure(&planes, &pyramid.levels()[0], &never).unwrap();
        assert_eq!(noise.sites[1], NoiseModel::default());

        noise.complete(&planes, 1.0, &never).unwrap();

        assert!(noise.sites[1].variance(0.5) > 0.0);
        assert!(
            [0, 2, 3]
                .iter()
                .any(|site| noise.sites[*site] == noise.sites[1])
        );
    }

    #[test]
    fn noise_at_one_brightness_is_taken_for_that_of_the_light() {
        let line = lower_line(&[Tile {
            brightness: 0.5,
            variance: 1e-4,
        }]);
        assert!((line.variance(0.25) / 5e-5 - 1.0).abs() < 1e-3, "{line:?}");
        assert!(line.variance(0.0) < 1e-12, "{line:?}");
    }
}
