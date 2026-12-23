//! Sums values over overlapping tiles.

use rayon::prelude::*;
use rohditor_image::allocate_zeroed_f32;

use super::light::Light;
use crate::align::tile_count;
use crate::tiles::{TILE, TILE_SAMPLES, TILE_STEP, blend_window};
use crate::{IsCancelled, MergeError, checkpoint};

const FIELDS: usize = 5;

/// For every block of a tile, four values times their weight, and the weight.
pub(super) type WeightedTile = [(Light, f32); TILE_SAMPLES];

/// The sum of all tiles added so far, which the window of [`blend_window`] lets blend.
pub(super) struct TileSum {
    /// With a border of one [`TILE_STEP`], since the outer tiles reach past the image.
    sum: Vec<f32>,
    width: usize,
    columns: usize,
    rows: usize,
}

impl TileSum {
    /// For site planes of `width` x `height`.
    pub(super) fn new(width: usize, height: usize) -> Result<Self, MergeError> {
        let (columns, rows) = (tile_count(width), tile_count(height));
        // Tiles overlap by half.
        let span = |tiles: usize| (tiles + 1) * TILE_STEP;
        Ok(Self {
            sum: allocate_zeroed_f32(span(columns) * span(rows) * FIELDS)?,
            width: span(columns),
            columns,
            rows,
        })
    }

    /// Adds what `tile` gives for every tile. `init` makes the buffers each thread needs.
    pub(super) fn add<W>(
        &mut self,
        is_cancelled: IsCancelled,
        init: impl Fn() -> W + Sync + Send,
        tile: impl Fn(&mut W, [usize; 2]) -> Option<WeightedTile> + Sync + Send,
    ) -> Result<(), MergeError> {
        let (columns, rows) = (self.columns, self.rows);
        let window = blend_window();
        let step = TILE_STEP * self.width * FIELDS;
        let row_len = self.width * FIELDS;
        // A row of tiles overlaps its neighbors, so the even rows run in parallel, then the odd.
        for parity in 0..2 {
            self.sum[parity * step..]
                .par_chunks_mut(2 * step)
                .enumerate()
                .map(|(index, band)| (2 * index + parity, band))
                .filter(|(row, _)| *row < rows && !is_cancelled())
                .for_each_init(&init, |work, (row, band)| {
                    for column in 0..columns {
                        let Some(tile) = tile(work, [column, row]) else {
                            continue;
                        };
                        let rows = band.chunks_exact_mut(row_len);
                        for ((blocks, sums), down) in
                            tile.as_chunks::<TILE>().0.iter().zip(rows).zip(window)
                        {
                            let sums = &mut sums.as_chunks_mut::<FIELDS>().0[column * TILE_STEP..];
                            for (((values, weight), sum), across) in
                                blocks.iter().zip(sums).zip(window)
                            {
                                for (sum, value) in sum.iter_mut().zip(values) {
                                    *sum += down * across * value;
                                }
                                sum[4] += down * across * weight;
                            }
                        }
                    }
                });
            checkpoint(is_cancelled)?;
        }
        Ok(())
    }

    /// The weighted sums and the sum of the weights at a block.
    pub(super) fn get(&self, x: usize, y: usize) -> (Light, f32) {
        let index = (y + TILE_STEP) * self.width + x + TILE_STEP;
        let [a, b, c, d, weight] = self.sum.as_chunks::<FIELDS>().0[index];
        ([a, b, c, d], weight)
    }
}
