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

use rayon::prelude::*;
use rohditor_image::allocate_zeroed_f32;
use rustfft::num_complex::Complex;

use crate::align::{TileShifts, tile_count};
use crate::noise::BurstNoise;
use crate::site_planes::SitePlanes;
use crate::tiles::{TILE, TILE_SAMPLES, TILE_STEP, TileTransform, blend_window, keep_matching};
use crate::{IsCancelled, MergeError, checkpoint};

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
            window: blend_window(),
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
