//! Aligns the frames of a burst and merges them into one mosaic with less noise, or those of a
//! bracket into one with more range between highlights and shadows.
//!
//! Every frame is aligned to one of them, the **base photo** (`base` in the code), and added to it tile by tile. What does
//! not match the base (something that moved, a tile that could not be aligned) is left out, so
//! the result shows the base photo's moment. The result is a [`RawFrame`] again: a mosaic
//! with the base's CFA pattern, size and metadata, ready for `rohditor_raw::write_dng`.
//!
//! [`BurstMerge`] takes the frames one at a time, so only the base and one other frame are held:
//!
//! 1. [`BurstMerge::new`] measures the base's noise and builds its brightness pyramid.
//! 2. [`BurstMerge::add`] aligns a frame ([`align`]) and adds its difference from the base
//!    ([`combine`]).
//! 3. [`BurstMerge::finish`] adds the averaged differences to the base.
//!
//! Every step works on the four CFA sites of the mosaic apart from each other, as four images of
//! half the size (**site planes**). A shift by whole site-plane pixels is a shift by an even
//! number of photosites, so a red sample only ever meets red samples and nothing is interpolated.
//!
//! The merge follows Hasinoff et al., "Burst photography for high dynamic range and low-light
//! imaging on mobile cameras" (SIGGRAPH Asia 2016).
//!
//! [`HdrMerge`] works the same way on a **bracket**, photos of one scene with different exposures.
//! It brings them to one scale, weights them by their noise and takes what clips in the base
//! from the darker ones ([`hdr`]).
//!
//! # Limits
//!
//! The tests hold the merge to these on synthetic bursts: tiles are aligned to within 1.5
//! photosites for shifts of up to a tenth of the frame and 2 degrees of rotation, also with
//! heavy noise. Eight frames leave about 0.40 of one frame's noise (the ideal is 0.35).
//! Something that moved leaves no trace above 0.4% of white.
//!
//! In synthetic handheld brackets of three frames, 2 stops apart, highlights that clip in the base
//! come back within 0.3% on average, with the noise of the dark frame. The noise in the shadows
//! falls to less than half (0.46, the ideal is 0.44). Where something moved in front of what
//! clips in the base, the base only says that it was brighter than white: it becomes a white
//! at least that bright.

#![cfg_attr(test, allow(clippy::unwrap_used))]

mod align;
mod burst;
#[cfg(test)]
mod burst_tests;
mod combine;
mod compatibility;
mod hdr;
mod noise;
mod pyramid;
mod sharpness;
mod site_planes;
#[cfg(test)]
mod test_support;
mod tiles;

pub use burst::{BurstMerge, MergeStrength};
pub use compatibility::{Mismatch, bracket_order, check_bracket, check_compatible};
pub use hdr::HdrMerge;
pub use sharpness::sharpness;
pub use site_planes::check_supported;

use rohditor_image::ImageError;
use thiserror::Error;

#[cfg(doc)]
use rohditor_raw::RawFrame;

/// Why a burst could not be merged.
#[derive(Debug, PartialEq, Error)]
pub enum MergeError {
    #[error("merging was cancelled")]
    Cancelled,
    /// The frame is not a Bayer mosaic with usable levels.
    #[error("cannot merge this photo: {reason}")]
    Unsupported { reason: String },
    /// The frame does not belong to the base.
    #[error(transparent)]
    Mismatch(#[from] Mismatch),
    #[error(transparent)]
    Image(#[from] ImageError),
}

/// Asked between rows of tiles whether the caller still wants the result.
pub type IsCancelled<'a> = &'a (dyn Fn() -> bool + Sync);

fn checkpoint(is_cancelled: IsCancelled) -> Result<(), MergeError> {
    if is_cancelled() {
        Err(MergeError::Cancelled)
    } else {
        Ok(())
    }
}
