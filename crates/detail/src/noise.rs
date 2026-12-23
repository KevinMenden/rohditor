//! Poisson–Gaussian noise estimate: `sigma^2(x) = a * x + b`.
//!
//! The finest à-trous detail band of a plane is dominated by noise wherever
//! the image is flat. We take the flattest tiles, bin them by brightness and
//! fit a line through the per-bin noise variances.
//!
//! A photo of dense texture (foliage, gravel, fabric) may have no flat tiles
//! at all: the flattest ones are still texture, and their detail reads as
//! heavy noise. The second detail band tells them apart. Noise is finest-scale,
//! so a noise tile has little energy in the second band compared with the
//! first; texture has structure at both scales. When too few of the chosen
//! tiles look like noise, the profile says so ([`NoiseProfile::confident`]).

use crate::atrous::smooth;
use crate::{CancellationCheck, DetailError, Plane};

const TILE: usize = 16;
/// Fraction (1/4) of tiles per bin, lowest detail energy, assumed free of
/// image structure.
const FLAT_FRACTION_NUM: usize = 1;
const FLAT_FRACTION_DEN: usize = 4;
const MAX_BINS: usize = 16;
/// Pooled detail samples need enough tiles to give a stable MAD.
const MIN_TILES_PER_BIN: usize = 8;
/// Fewer usable bins than this fall back to a flat sigma.
const MIN_BINS: usize = 8;
/// Std-dev of (x - B3 * x) for unit white noise: sqrt(1 - 2*h0 + sum(h^2)).
const DETAIL_NOISE_GAIN: f32 = 0.890_8;
/// MAD to standard deviation for Gaussian data.
const MAD_TO_SIGMA: f32 = 1.482_6;
/// A tile looks like noise when the RMS of its second detail band is at most
/// this fraction of the first band's. White noise gives about 0.23, the
/// demosaiced noise of sky and walls in real photos mostly 0.26–0.37 (medians
/// 0.30–0.35), the flattest tiles of densely textured photos and of the
/// synthetic texture scenes mostly 0.65 and more (10th percentiles 0.65–0.92).
/// Noise added to texture moves its tiles towards the noise ratio.
const NOISE_BAND_RATIO: f32 = 0.6;
/// At least this fraction of the tiles the estimate rests on must look like
/// noise for the profile to be [`NoiseProfile::confident`]. Base-ISO photos
/// with some sky or wall measure 0.58–0.98, ones that are mostly foliage,
/// branches or rocks 0.02–0.25.
const MIN_NOISE_FRACTION: f32 = 0.4;
/// Detail RMS below which a tile is flat whatever its band ratio: far below
/// the noise of any sensor, where the ratio only compares float round-off.
const FLAT_RMS: f64 = 1.0e-4;

/// Fitted noise model for one plane.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct NoiseProfile {
    /// Signal-dependent (shot) variance slope.
    pub a: f32,
    /// Signal-independent (read) variance.
    pub b: f32,
    /// Number of brightness bins that went into the fit; 0 means the flat
    /// fallback (`a = 0`) was used.
    pub bins: usize,
    /// Whether the tiles the estimate rests on look like noise. When they
    /// don't, the plane had no flat areas and the estimate measured texture:
    /// it is too high, and nothing should be decided from it automatically.
    pub confident: bool,
}

impl NoiseProfile {
    /// Noise variance expected at signal level `x`.
    #[must_use]
    pub fn variance(&self, x: f32) -> f32 {
        self.a * x.max(0.0) + self.b
    }

    /// Standard deviation expected at signal level `x`.
    #[must_use]
    pub fn sigma(&self, x: f32) -> f32 {
        self.variance(x).sqrt()
    }

    /// The profile of the same plane with every value multiplied by `gain`.
    #[must_use]
    pub fn scaled(self, gain: f32) -> Self {
        Self {
            a: self.a * gain,
            b: self.b * gain * gain,
            ..self
        }
    }
}

/// Statistics of one `TILE` × `TILE` tile.
struct Tile {
    /// Mean square of the finest detail band.
    energy: f32,
    /// Mean of the brightness plane.
    brightness: f32,
    /// Whether the tile looks like noise rather than texture.
    noise: bool,
    x: usize,
    y: usize,
}

/// Estimate the noise of `plane`, binning by the matching `brightness` plane
/// (normally the balanced luma; for luma itself pass the same plane).
pub fn estimate_noise(
    plane: &Plane,
    brightness: &Plane,
    cancellation: &dyn CancellationCheck,
) -> Result<NoiseProfile, DetailError> {
    plane.same_size(brightness)?;
    let (w, h) = (plane.width(), plane.height());
    if w < TILE || h < TILE {
        return Err(DetailError::InvalidDimensions {
            width: w,
            height: h,
        });
    }
    // The first two à-trous smoothings. The detail bands are their
    // differences (`plane - fine`, `fine - coarse`), formed per pixel where
    // they are read instead of being stored as planes of their own.
    let fine = smooth(plane, 1, cancellation)?;
    let coarse = smooth(&fine, 2, cancellation)?;
    let bands = Bands {
        plane,
        fine: &fine,
        coarse: &coarse,
    };
    let mut tiles = bands.measure_tiles(brightness);
    if cancellation.is_cancelled() {
        return Err(DetailError::Cancelled);
    }
    // Equal-count brightness bins first, flattest tiles second: choosing the
    // flattest tiles globally would favour dark (low-noise) regions and bias
    // the slope.
    tiles.sort_by(|a, b| a.brightness.total_cmp(&b.brightness));
    let bin_count =
        (tiles.len() * FLAT_FRACTION_NUM / FLAT_FRACTION_DEN / MIN_TILES_PER_BIN).min(MAX_BINS);
    let (mut profile, estimates) = if bin_count < MIN_BINS {
        // Too little data for a slope: one flat sigma.
        let estimate = bands.bin_estimate(&mut tiles);
        let profile = NoiseProfile {
            a: 0.0,
            b: estimate.variance,
            bins: 0,
            confident: true,
        };
        (profile, vec![estimate])
    } else {
        let estimates = bands.bin_estimates(&mut tiles, bin_count);
        let points: Vec<(f32, f32)> = estimates
            .iter()
            .map(|e| (e.brightness, e.variance))
            .collect();
        (fit_line(&points), estimates)
    };
    // How many of the tiles the estimate rests on look like noise.
    let chosen: usize = estimates.iter().map(|e| e.chosen).sum();
    let noise_like: usize = estimates.iter().map(|e| e.noise_like).sum();
    profile.confident = noise_like as f32 >= MIN_NOISE_FRACTION * chosen as f32;
    Ok(profile)
}

/// A plane and its first two à-trous smoothings, from which the finest two
/// detail bands are read.
struct Bands<'a> {
    plane: &'a Plane,
    fine: &'a Plane,
    coarse: &'a Plane,
}

/// One brightness bin's noise variance at its mean brightness.
struct BinEstimate {
    brightness: f32,
    variance: f32,
    /// Tiles the estimate rests on, and how many of them look like noise.
    chosen: usize,
    noise_like: usize,
}

impl Bands<'_> {
    /// Statistics of every whole tile, in row-major order, measured in
    /// parallel per row of tiles.
    fn measure_tiles(&self, brightness: &Plane) -> Vec<Tile> {
        use rayon::prelude::*;
        let (w, h) = (self.plane.width(), self.plane.height());
        let rows: Vec<Vec<Tile>> = (0..h / TILE)
            .into_par_iter()
            .map(|row| self.measure_tile_row(brightness, row * TILE, w / TILE))
            .collect();
        rows.into_iter().flatten().collect()
    }

    /// The `columns` tiles whose top row is `top`. Rows are read whole, so
    /// each tile's sums run over its rows in order, then over its columns.
    fn measure_tile_row(&self, brightness: &Plane, top: usize, columns: usize) -> Vec<Tile> {
        fn read(plane: &Plane, y: usize, len: usize) -> &[f32] {
            &plane.data()[y * plane.width()..][..len]
        }
        let len = columns * TILE;
        // Per tile: finest-band energy, second-band energy, brightness sum.
        let mut sums = vec![(0.0_f64, 0.0_f64, 0.0_f64); columns];
        for y in top..top + TILE {
            let (plane, fine, coarse) = (
                read(self.plane, y, len),
                read(self.fine, y, len),
                read(self.coarse, y, len),
            );
            let light = read(brightness, y, len);
            for (column, sum) in sums.iter_mut().enumerate() {
                for x in column * TILE..(column + 1) * TILE {
                    sum.0 += f64::from(plane[x] - fine[x]).powi(2);
                    sum.1 += f64::from(fine[x] - coarse[x]).powi(2);
                    sum.2 += f64::from(light[x]);
                }
            }
        }
        let n = (TILE * TILE) as f64;
        sums.into_iter()
            .enumerate()
            .map(|(column, (energy, coarse_energy, light))| Tile {
                energy: (energy / n) as f32,
                brightness: (light / n) as f32,
                // A tile without detail is flat: it counts with the noise.
                noise: energy <= FLAT_RMS.powi(2) * n
                    || coarse_energy <= f64::from(NOISE_BAND_RATIO).powi(2) * energy,
                x: column * TILE,
                y: top,
            })
            .collect()
    }

    /// [`Self::bin_estimate`] of `bin_count` equal-count bins of `tiles`
    /// (sorted by brightness), in parallel.
    fn bin_estimates(&self, tiles: &mut [Tile], bin_count: usize) -> Vec<BinEstimate> {
        use rayon::prelude::*;
        let len = tiles.len();
        let mut bins = Vec::with_capacity(bin_count);
        let mut rest = tiles;
        for i in 0..bin_count {
            let size = (i + 1) * len / bin_count - i * len / bin_count;
            let (bin, tail) = rest.split_at_mut(size);
            bins.push(bin);
            rest = tail;
        }
        bins.into_par_iter()
            .map(|bin| self.bin_estimate(bin))
            .collect()
    }

    /// Noise variance of the flattest tiles of `group` (reordered), from
    /// the MAD of their finest-band samples.
    fn bin_estimate(&self, group: &mut [Tile]) -> BinEstimate {
        group.sort_by(|a, b| a.energy.total_cmp(&b.energy));
        let flat = &group[..(group.len() * FLAT_FRACTION_NUM / FLAT_FRACTION_DEN).max(1)];
        let w = self.plane.width();
        let mut samples = Vec::with_capacity(flat.len() * TILE * TILE);
        for tile in flat {
            for y in tile.y..tile.y + TILE {
                let row = y * w + tile.x..y * w + tile.x + TILE;
                let (plane, fine) = (&self.plane.data()[row.clone()], &self.fine.data()[row]);
                samples.extend(plane.iter().zip(fine).map(|(p, f)| p - f));
            }
        }
        let sigma = MAD_TO_SIGMA * mad(&mut samples) / DETAIL_NOISE_GAIN;
        BinEstimate {
            brightness: flat.iter().map(|t| t.brightness).sum::<f32>() / flat.len() as f32,
            variance: sigma * sigma,
            chosen: flat.len(),
            noise_like: flat.iter().filter(|t| t.noise).count(),
        }
    }
}

/// Median absolute deviation about the median (reorders `values`).
fn mad(values: &mut [f32]) -> f32 {
    let median = *values
        .select_nth_unstable_by(values.len() / 2, f32::total_cmp)
        .1;
    for v in values.iter_mut() {
        *v = (*v - median).abs();
    }
    *values
        .select_nth_unstable_by(values.len() / 2, f32::total_cmp)
        .1
}

/// Least-squares `variance = a * x + b`, both clamped to be non-negative.
fn fit_line(points: &[(f32, f32)]) -> NoiseProfile {
    let n = points.len() as f64;
    let (mut sx, mut sy, mut sxx, mut sxy) = (0.0_f64, 0.0_f64, 0.0_f64, 0.0_f64);
    for &(x, y) in points {
        let (x, y) = (f64::from(x), f64::from(y));
        sx += x;
        sy += y;
        sxx += x * x;
        sxy += x * y;
    }
    let denominator = n * sxx - sx * sx;
    let slope = if denominator.abs() < 1e-18 {
        0.0
    } else {
        (n * sxy - sx * sy) / denominator
    };
    let a = slope.max(0.0);
    // Refit the intercept for the clamped slope.
    let b = ((sy - a * sx) / n).max(0.0);
    NoiseProfile {
        a: a as f32,
        b: b as f32,
        bins: points.len(),
        confident: true,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::NeverCancelled;
    use crate::test_support::Gauss;

    fn noisy_ramp(a: f32, b: f32) -> Plane {
        let (w, h) = (512, 512);
        let mut rng = Gauss(7);
        let data = (0..w * h)
            .map(|i| {
                // Horizontal ramp 0.05..0.95; the top third also carries fine texture
                // that the flat-tile selection must ignore.
                let x = 0.05 + 0.9 * (i % w) as f32 / (w - 1) as f32;
                let texture = if i / w < h / 3 {
                    0.05 * ((i % 5) as f32 - 2.0)
                } else {
                    0.0
                };
                let signal = x + texture;
                signal + (a * x + b).sqrt() * rng.next()
            })
            .collect();
        Plane::new(w, h, data).unwrap()
    }

    #[test]
    fn recovers_known_poisson_gaussian_parameters() {
        for (a, b) in [(0.002_f32, 0.0001_f32), (0.01, 0.0004), (0.03, 0.001)] {
            let plane = noisy_ramp(a, b);
            // The ramp's clean brightness is the binning key.
            let brightness = Plane::new(
                512,
                512,
                (0..512 * 512)
                    .map(|i| 0.05 + 0.9 * (i % 512) as f32 / 511.0)
                    .collect(),
            )
            .unwrap();
            let p = estimate_noise(&plane, &brightness, &NeverCancelled).unwrap();
            assert!(p.bins >= MIN_BINS, "{p:?}");
            assert!(p.confident, "{p:?}");
            // Compare the fitted model against the truth across the range
            // (a and b individually are poorly conditioned).
            for x in [0.1_f32, 0.5, 0.9] {
                let truth = (a * x + b).sqrt();
                let err = (p.sigma(x) - truth).abs() / truth;
                assert!(err < 0.15, "a={a} b={b} x={x}: {p:?} err {err}");
            }
        }
    }

    #[test]
    fn small_planes_fall_back_to_flat_sigma() {
        let mut rng = Gauss(3);
        let data = (0..128 * 128).map(|_| 0.5 + 0.02 * rng.next()).collect();
        let plane = Plane::new(128, 128, data).unwrap();
        let p = estimate_noise(&plane, &plane, &NeverCancelled).unwrap();
        assert_eq!((p.a, p.bins, p.confident), (0.0, 0, true));
        assert!((p.b.sqrt() - 0.02).abs() / 0.02 < 0.15, "{p:?}");
    }

    /// A `w` × `h` checkerboard of `cell`-pixel cells `contrast` apart, plus
    /// noise of `sigma`: no tile is flat.
    fn checkerboard_of(w: usize, h: usize, cell: usize, contrast: f32, sigma: f32) -> Plane {
        let mut rng = Gauss(11);
        let data = (0..w * h)
            .map(|i| {
                let (x, y) = (i % w, i / w);
                let sign = if (x / cell + y / cell).is_multiple_of(2) {
                    1.0
                } else {
                    -1.0
                };
                0.4 + sign * contrast / 2.0 + sigma * rng.next()
            })
            .collect();
        Plane::new(w, h, data).unwrap()
    }

    fn checkerboard(cell: usize, contrast: f32, sigma: f32) -> Plane {
        checkerboard_of(512, 512, cell, contrast, sigma)
    }

    fn estimate(plane: &Plane) -> NoiseProfile {
        let brightness = Plane::filled(plane.width(), plane.height(), 0.4).unwrap();
        estimate_noise(plane, &brightness, &NeverCancelled).unwrap()
    }

    #[test]
    fn dense_texture_is_not_mistaken_for_noise() {
        // Cells smaller than a tile: every tile has edges, and the clean
        // texture would read as strong noise. (A pattern of 2–3 px cells
        // puts its energy into the finest band like noise and is not caught.)
        for cell in [6, 12] {
            let p = estimate(&checkerboard(cell, 0.4, 0.0));
            assert!(!p.confident, "cell {cell}: {p:?}");
            assert!(p.sigma(0.4) > 0.01, "the texture reads as noise: {p:?}");
        }
    }

    #[test]
    fn small_planes_of_texture_are_not_confident_either() {
        // Too few tiles for a slope: the flat-sigma fallback.
        let p = estimate(&checkerboard_of(128, 128, 6, 0.4, 0.0));
        assert_eq!(p.bins, 0, "{p:?}");
        assert!(!p.confident, "{p:?}");
    }

    #[test]
    fn noise_stronger_than_the_texture_is_still_measured() {
        let p = estimate(&checkerboard(6, 0.02, 0.05));
        assert!(p.confident, "{p:?}");
        assert!((p.sigma(0.4) - 0.05).abs() / 0.05 < 0.15, "{p:?}");
    }

    #[test]
    fn non_square_planes_tell_texture_from_noise() {
        // Wide and tall planes, sides not a multiple of the tile: a band read
        // with x and y swapped goes out of bounds or lands on the wrong tile.
        for (w, h) in [(720, 200), (200, 720)] {
            let texture = estimate(&checkerboard_of(w, h, 6, 0.4, 0.0));
            assert!(texture.bins >= MIN_BINS, "{w}×{h}: {texture:?}");
            assert!(!texture.confident, "{w}×{h}: {texture:?}");
            let noise = estimate(&checkerboard_of(w, h, 6, 0.02, 0.05));
            assert!(noise.confident, "{w}×{h}: {noise:?}");
            assert!(
                (noise.sigma(0.4) - 0.05).abs() / 0.05 < 0.15,
                "{w}×{h}: {noise:?}"
            );
        }
    }

    #[test]
    fn the_estimate_of_a_fixed_plane_does_not_change() {
        // Cached estimates are keyed by `NOISE_ESTIMATOR_VERSION` in
        // rohditor-core: when these pinned values change, bump it. The plane
        // is non-square, not a multiple of the tile, half noise and half
        // texture, with brightness varying along both axes.
        let (w, h) = (333_usize, 215_usize);
        let mut rng = Gauss(23);
        let data = (0..w * h)
            .map(|i| {
                let (x, y) = (i % w, i / w);
                let signal = 0.1 + 0.6 * x as f32 / w as f32 + 0.2 * y as f32 / h as f32;
                let texture = if y < h / 2 && (x / 5 + y / 7).is_multiple_of(2) {
                    0.03
                } else {
                    0.0
                };
                signal + texture + (0.004 * signal + 0.0001).sqrt() * rng.next()
            })
            .collect();
        let plane = Plane::new(w, h, data).unwrap();
        let p = estimate_noise(&plane, &plane, &NeverCancelled).unwrap();
        // Bit patterns, so a change in rounding shows up too.
        assert_eq!(
            (p.a.to_bits(), p.b.to_bits(), p.bins, p.confident),
            (0x3b57_5e00, 0x398f_e578, 8, true),
            "{p:?}"
        );
    }

    #[test]
    fn rejects_planes_smaller_than_a_tile() {
        let p = Plane::filled(8, 8, 0.5).unwrap();
        assert!(estimate_noise(&p, &p, &NeverCancelled).is_err());
    }
}
