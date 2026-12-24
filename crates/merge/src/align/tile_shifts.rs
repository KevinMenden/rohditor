//! A shift for every merge tile, starting from the whole-image movement.

use rayon::prelude::*;

use super::Movement;
use super::matching::{Shift, Tile};
use crate::noise::NoiseModel;
use crate::pyramid::{Image, Pyramid};
use crate::tiles::{TILE, TILE_STEP};
use crate::{IsCancelled, MergeError, checkpoint};

/// The level the search starts at, or the coarsest there is. With [`FIRST_RADIUS`] this covers
/// 16 level 0 pixels (32 photosites) around the whole-image movement.
const FIRST_LEVEL: usize = 2;
const FIRST_RADIUS: i32 = 4;
const RADIUS: i32 = 1;
/// A tile leaves the whole-image movement only for a match that is better by this many standard
/// deviations of the noise. Tiles without texture never find one.
const MIN_GAIN: f32 = 4.0;

/// The shifts of a grid of tiles. Tile (0, 0) starts at (-8, -8) and each next one 8 pixels
/// later, so four tiles cover every pixel, and the tile in column `i` is centered on `8 * i` at
/// every pyramid level.
pub(crate) struct TileShifts {
    columns: usize,
    shifts: Vec<Shift>,
}

impl TileShifts {
    pub(crate) fn get(&self, column: usize, row: usize) -> Shift {
        self.shifts[row * self.columns + column]
    }

    fn rows(&self) -> usize {
        self.shifts.len() / self.columns
    }

    /// The up to four tiles of this coarser level around a tile of the next finer one.
    fn around(&self, column: usize, row: usize) -> impl Iterator<Item = Shift> + '_ {
        let pair = |i: usize, count: usize| [(i / 2).min(count - 1), i.div_ceil(2).min(count - 1)];
        let columns = pair(column, self.columns);
        pair(row, self.rows())
            .into_iter()
            .flat_map(move |row| columns.map(|column| self.get(column, row)))
    }
}

/// Tiles needed to cover `length` pixels twice.
pub(crate) const fn tile_count(length: usize) -> usize {
    length.div_ceil(TILE_STEP) + 1
}

pub(crate) fn find_shifts(
    base: &Pyramid,
    other: &Pyramid,
    movement: Movement,
    noise: &NoiseModel,
    is_cancelled: IsCancelled,
) -> Result<TileShifts, MergeError> {
    let first = FIRST_LEVEL.min(base.levels().len() - 1);
    let mut shifts = None;
    for level in (0..=first).rev() {
        checkpoint(is_cancelled)?;
        let search = LevelSearch {
            base: &base.levels()[level],
            other: &other.levels()[level],
            movement,
            noise,
            level,
        };
        shifts = Some(search.run(shifts.as_ref(), is_cancelled));
    }
    checkpoint(is_cancelled)?;
    // The loop runs at least once: a pyramid has a level.
    shifts.ok_or(MergeError::Cancelled)
}

struct LevelSearch<'a> {
    base: &'a Image,
    other: &'a Image,
    movement: Movement,
    noise: &'a NoiseModel,
    level: usize,
}

impl LevelSearch<'_> {
    fn run(&self, coarser: Option<&TileShifts>, is_cancelled: IsCancelled) -> TileShifts {
        let columns = tile_count(self.base.width());
        let mut shifts = vec![[0, 0]; columns * tile_count(self.base.height())];
        shifts
            .par_chunks_mut(columns)
            .enumerate()
            .filter(|_| !is_cancelled())
            .for_each(|(row, shifts)| {
                for (column, shift) in shifts.iter_mut().enumerate() {
                    *shift = self.tile(column, row, coarser);
                }
            });
        TileShifts { columns, shifts }
    }

    fn tile(&self, column: usize, row: usize, coarser: Option<&TileShifts>) -> Shift {
        let (x, y) = (column * TILE_STEP, row * TILE_STEP);
        let whole = self
            .movement
            .at_level(self.base, self.level, x as f32, y as f32);
        let tile = Tile {
            base: self.base,
            other: self.other,
            x: x as i32 - TILE_STEP as i32,
            y: y as i32 - TILE_STEP as i32,
            size: TILE,
        };
        let whole_difference = tile.difference(whole);
        let (shift, difference) = match coarser {
            None => tile.search(whole, FIRST_RADIUS),
            Some(coarser) => {
                let mut start = (whole, whole_difference);
                for shift in coarser.around(column, row) {
                    let shift = shift.map(|shift| 2 * shift);
                    if shift != start.0 {
                        let difference = tile.difference(shift);
                        if difference < start.1 {
                            start = (shift, difference);
                        }
                    }
                }
                tile.search(start.0, RADIUS)
            }
        };
        if shift == whole {
            return whole;
        }
        let needed = MIN_GAIN * tile.difference_noise(whole, self.noise, self.level);
        if whole_difference - difference > needed {
            shift
        } else {
            whole
        }
    }
}
