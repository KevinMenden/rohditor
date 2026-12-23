//! Finds where every tile of the base lies in another frame.
//!
//! First the whole image ([`whole_image`]): one movement with rotation, fitted to the shifts of
//! tiles across the frame. Then each tile on its own ([`tile_shifts`]), which follows what the
//! whole-image movement cannot: parallax, lens distortion and things that moved. Both go from
//! the coarsest pyramid level to the finest.

mod matching;
mod tile_shifts;
mod whole_image;

pub(crate) use tile_shifts::{TileShifts, find_shifts, tile_count};
pub(crate) use whole_image::{Movement, find_movement};

use crate::noise::NoiseModel;
use crate::pyramid::Pyramid;
use crate::{IsCancelled, MergeError};

/// The shift of every merge tile of `base` to its match in `other`. `noise` is that of level 0.
pub(crate) fn align(
    base: &Pyramid,
    other: &Pyramid,
    noise: &NoiseModel,
    is_cancelled: IsCancelled,
) -> Result<TileShifts, MergeError> {
    let movement = find_movement(base, other, noise, is_cancelled)?;
    find_shifts(base, other, movement, noise, is_cancelled)
}
