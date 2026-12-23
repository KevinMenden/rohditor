//! Adds a frame to the merge, tile by tile and frequency by frequency.
//!
//! For a tile of the base and its match in the other frame, the difference is split into spatial
//! frequencies. A frequency that differs by about as much as noise does is averaged; one that
//! differs more shows something else than the base and is left out. With `d` the difference,
//! `v` its variance by noise alone and `s` the strength, the part that is kept is
//!
//! ```text
//! d * s v / (|d|² + s v)
//! ```
//!
//! The kept differences are summed with a window that lets overlapping tiles blend. The
//! base plus their mean over all frames, the base included, is the merged image.

use std::sync::Arc;

use rayon::prelude::*;
use rohditor_image::allocate_zeroed_f32;
use rustfft::num_complex::Complex;
use rustfft::{Fft, FftPlanner};

use crate::align::{TileShifts, tile_count};
use crate::noise::BurstNoise;
use crate::site_planes::SitePlanes;
use crate::{IsCancelled, MergeError, checkpoint};

/// Side of a merge tile and the distance between two tiles, in site-plane pixels.
pub(crate) const TILE: usize = 16;
pub(crate) const TILE_STEP: usize = TILE / 2;
const TILE_SAMPLES: usize = TILE * TILE;

/// The summed differences of the frames added so far, in normalized units.
pub(crate) struct DifferenceSum {
    /// Laid out like the mosaic, with a border of one [`TILE_STEP`] of site-plane pixels, since
    /// the outer tiles reach past the image.
    sum: Vec<f32>,
    width: usize,
    columns: usize,
    rows: usize,
    transform: TileTransform,
    window: [f32; TILE],
}

/// What a frame is compared with.
pub(crate) struct Comparison<'a> {
    pub(crate) base: &'a SitePlanes<'a>,
    pub(crate) other: &'a SitePlanes<'a>,
    pub(crate) shifts: &'a TileShifts,
    pub(crate) noise: &'a BurstNoise,
    pub(crate) strength: f32,
}

impl DifferenceSum {
    /// For site planes of `width` x `height`.
    pub(crate) fn new(width: usize, height: usize) -> Result<Self, MergeError> {
        let (columns, rows) = (tile_count(width), tile_count(height));
        // Tiles overlap by half, so `n` of them span `n + 1` steps of two photosites a pixel.
        let span = |tiles: usize| (tiles + 1) * TILE;
        Ok(Self {
            sum: allocate_zeroed_f32(span(columns) * span(rows))?,
            width: span(columns),
            columns,
            rows,
            transform: TileTransform::new(),
            // The raised cosine and its copy half a tile away add up to 1.
            window: std::array::from_fn(|i| {
                let angle = std::f32::consts::TAU * (i as f32 + 0.5) / TILE as f32;
                0.5 - 0.5 * angle.cos()
            }),
        })
    }

    pub(crate) fn add(
        &mut self,
        comparison: &Comparison,
        is_cancelled: IsCancelled,
    ) -> Result<(), MergeError> {
        let (columns, rows, width) = (self.columns, self.rows, self.width);
        let (transform, window) = (&self.transform, &self.window);
        // A row of tiles overlaps its neighbors, so the even rows run in parallel, then the odd.
        for parity in 0..2 {
            self.sum[parity * TILE * width..]
                .par_chunks_mut(2 * TILE * width)
                .enumerate()
                .map(|(index, band)| (2 * index + parity, band))
                .filter(|(row, _)| *row < rows && !is_cancelled())
                .for_each_init(
                    || TileWork::new(transform),
                    |work, (row, band)| {
                        for column in 0..columns {
                            for pair in [[0, 1], [2, 3]] {
                                if work.compare(comparison, column, row, pair) {
                                    work.add_to(band, width, column, pair, window);
                                }
                            }
                        }
                    },
                );
            checkpoint(is_cancelled)?;
        }
        Ok(())
    }

    /// The sums of one row of the area, both sites of it, from its left edge.
    pub(crate) fn row(&self, y: usize) -> &[f32] {
        &self.sum[(y + TILE) * self.width + TILE..(y + TILE + 1) * self.width]
    }
}

/// The buffers one thread needs.
struct TileWork<'a> {
    transform: &'a TileTransform,
    /// The differences of two sites, one as the real part and one as the imaginary part.
    tile: [Complex<f32>; TILE_SAMPLES],
    scratch: Vec<Complex<f32>>,
}

impl<'a> TileWork<'a> {
    fn new(transform: &'a TileTransform) -> Self {
        Self {
            transform,
            tile: [Complex::default(); TILE_SAMPLES],
            scratch: vec![Complex::default(); transform.scratch_len()],
        }
    }

    /// Fills the tile with the part of the difference to keep, for two sites. False when there
    /// is none.
    fn compare(
        &mut self,
        comparison: &Comparison,
        column: usize,
        row: usize,
        sites: [usize; 2],
    ) -> bool {
        let Some(means) = self.load(comparison, column, row, sites) else {
            return false;
        };
        let kept_variance = [0, 1].map(|i| {
            let variance = comparison.noise.sites[sites[i]].variance(means[i]);
            // Both frames are noisy, and the transform adds up all samples of the tile.
            comparison.strength * 2.0 * variance * TILE_SAMPLES as f32
        });
        self.transform.forward(&mut self.tile, &mut self.scratch);
        keep_matching(&mut self.tile, kept_variance);
        self.transform.inverse(&mut self.tile, &mut self.scratch);
        true
    }

    /// Loads the differences and returns the mean of the base for each site. Where either frame
    /// is clipped or has no sample, the difference is 0: the base stands for itself. `None` when
    /// it is 0 everywhere.
    fn load(
        &mut self,
        comparison: &Comparison,
        column: usize,
        row: usize,
        sites: [usize; 2],
    ) -> Option<[f32; 2]> {
        let (base, other) = (comparison.base, comparison.other);
        let shift = comparison
            .shifts
            .get(column, row)
            .map(|shift| shift as isize);
        let start = [column, row].map(|i| (i * TILE_STEP) as isize - TILE_STEP as isize);
        // The part of the tile that lies inside both frames.
        let inside = |axis: usize, length: usize| {
            let (start, shift, length) = (start[axis], shift[axis], length as isize);
            let first = start.max(-shift).max(0);
            let end = (start + TILE as isize).min(length).min(length - shift);
            (first < end).then(|| (first as usize, (end - first) as usize))
        };
        self.tile.fill(Complex::default());
        let (x, width) = inside(0, base.width())?;
        let (y, height) = inside(1, base.height())?;
        let offset = (x as isize - start[0]) as usize;
        let mut sums = [0.0_f32; 2];
        let mut differs = false;
        for y in y..y + height {
            let tile_row = (y as isize - start[1]) as usize * TILE + offset;
            let samples = &mut self.tile[tile_row..tile_row + width];
            let moved = (
                (x as isize + shift[0]) as usize,
                (y as isize + shift[1]) as usize,
            );
            for (part, site) in sites.into_iter().enumerate() {
                let own = base.row(site, x, y, width);
                let others = other.row(site, moved.0, moved.1, width);
                let clipped = other.clipping_with(base, site);
                for (sample, (own, other)) in samples.iter_mut().zip(own.zip(others)) {
                    sums[part] += own;
                    if own >= clipped || other >= clipped {
                        continue;
                    }
                    let difference = other - own;
                    differs |= difference != 0.0;
                    if part == 0 {
                        sample.re = difference;
                    } else {
                        sample.im = difference;
                    }
                }
            }
        }
        differs.then(|| sums.map(|sum| sum / (width * height) as f32))
    }

    fn add_to(
        &self,
        band: &mut [f32],
        width: usize,
        column: usize,
        sites: [usize; 2],
        window: &[f32; TILE],
    ) {
        for (y, samples) in self.tile.as_chunks::<TILE>().0.iter().enumerate() {
            let start = (2 * y + sites[0] / 2) * width + column * TILE;
            let row = &mut band[start..start + 2 * TILE];
            for (x, (pair, sample)) in row
                .as_chunks_mut::<2>()
                .0
                .iter_mut()
                .zip(samples)
                .enumerate()
            {
                let weight = window[y] * window[x];
                pair[0] += weight * sample.re;
                pair[1] += weight * sample.im;
            }
        }
    }
}

/// Scales every frequency of two sites' differences by how well it matches the noise.
/// `kept_variance` is the `s v` of the module documentation, for each site.
///
/// The two sites were transformed together, one as the real part and one as the imaginary part.
/// The transform of a real image is the same at opposite frequencies apart from a sign, which
/// tells the two apart again.
fn keep_matching(tile: &mut [Complex<f32>; TILE_SAMPLES], kept_variance: [f32; 2]) {
    let keep = |value: Complex<f32>, variance: f32| {
        // Without noise, only equal samples match.
        let sum = value.norm_sqr() + variance;
        if sum > 0.0 {
            value * (variance / sum)
        } else {
            value
        }
    };
    let i = Complex::new(0.0, 1.0);
    for y in 0..TILE {
        for x in 0..TILE {
            let index = y * TILE + x;
            let opposite = (TILE - y) % TILE * TILE + (TILE - x) % TILE;
            if opposite < index {
                continue;
            }
            let (value, mirrored) = (tile[index], tile[opposite].conj());
            let first = keep((value + mirrored) * 0.5, kept_variance[0]);
            let second = keep((value - mirrored) * 0.5 * -i, kept_variance[1]);
            tile[index] = first + second * i;
            tile[opposite] = first.conj() + second.conj() * i;
        }
    }
}

/// The two-dimensional Fourier transform of a tile. The frequencies come out with rows and
/// columns swapped, which [`keep_matching`] does not mind and `inverse` undoes.
struct TileTransform {
    forward: Arc<dyn Fft<f32>>,
    inverse: Arc<dyn Fft<f32>>,
}

impl TileTransform {
    fn new() -> Self {
        let mut planner = FftPlanner::new();
        Self {
            forward: planner.plan_fft_forward(TILE),
            inverse: planner.plan_fft_inverse(TILE),
        }
    }

    fn scratch_len(&self) -> usize {
        self.forward
            .get_inplace_scratch_len()
            .max(self.inverse.get_inplace_scratch_len())
    }

    fn forward(&self, tile: &mut [Complex<f32>; TILE_SAMPLES], scratch: &mut [Complex<f32>]) {
        self.forward.process_with_scratch(tile, scratch);
        transpose(tile);
        self.forward.process_with_scratch(tile, scratch);
    }

    fn inverse(&self, tile: &mut [Complex<f32>; TILE_SAMPLES], scratch: &mut [Complex<f32>]) {
        self.inverse.process_with_scratch(tile, scratch);
        transpose(tile);
        self.inverse.process_with_scratch(tile, scratch);
        for sample in tile.iter_mut() {
            *sample *= 1.0 / TILE_SAMPLES as f32;
        }
    }
}

fn transpose(tile: &mut [Complex<f32>; TILE_SAMPLES]) {
    for y in 0..TILE {
        for x in y + 1..TILE {
            tile.swap(y * TILE + x, x * TILE + y);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::Gauss;

    fn noise_tile() -> [Complex<f32>; TILE_SAMPLES] {
        let mut gauss = Gauss(3);
        std::array::from_fn(|_| Complex::new(gauss.next(), 3.0 * gauss.next()))
    }

    fn run(tile: &mut [Complex<f32>; TILE_SAMPLES], kept_variance: [f32; 2]) {
        let transform = TileTransform::new();
        let mut scratch = vec![Complex::default(); transform.scratch_len()];
        transform.forward(tile, &mut scratch);
        keep_matching(tile, kept_variance);
        transform.inverse(tile, &mut scratch);
    }

    #[test]
    fn a_strong_merge_keeps_the_whole_difference_in_place() {
        let original = noise_tile();
        let mut tile = original;
        run(&mut tile, [1e9; 2]);
        for (value, original) in tile.iter().zip(&original) {
            assert!((value - original).norm() < 1e-3, "{value} {original}");
        }
    }

    #[test]
    fn the_two_sites_of_a_tile_do_not_mix() {
        let original = noise_tile();
        let mut tile = original;
        run(&mut tile, [1e9, 0.0]);
        for (value, original) in tile.iter().zip(&original) {
            assert!((value.re - original.re).abs() < 1e-3);
            assert!(value.im.abs() < 1e-3);
        }
    }

    #[test]
    fn a_frequency_that_does_not_match_leaves_the_others_alone() {
        // Weak noise, and a strong stripe pattern in one site.
        let mut gauss = Gauss(5);
        let noise: [f32; TILE_SAMPLES] = std::array::from_fn(|_| gauss.next());
        let stripes = |i: usize| 100.0 * (std::f32::consts::TAU * (i % TILE) as f32 / 4.0).cos();
        let mut tile = std::array::from_fn(|i| Complex::new(noise[i] + stripes(i), noise[i]));
        run(&mut tile, [100.0 * TILE_SAMPLES as f32; 2]);

        let left: f32 = tile.iter().map(|value| value.re * value.re).sum();
        let kept: f32 = tile.iter().map(|value| value.im * value.im).sum();
        assert!((0.85..1.15).contains(&(left / kept)), "{left} {kept}");
    }
}
