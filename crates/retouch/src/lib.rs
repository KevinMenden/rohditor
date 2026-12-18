//! Spot heal and clone on scene-linear RGB images.
//!
//! A [`RetouchSpot`] paints a target area of the photo with pixels from a source area: the
//! target moved by the spot's source offset. [`apply_spots`] applies a recipe's spots in order,
//! each to the result of the ones before it:
//!
//! * **Clone** blends the source over the target with the spot's feathered alpha and opacity.
//! * **Heal** first corrects the source so that it meets the target's surroundings: the ratio
//!   of target to source is known around the spot (where the alpha is 0), and a membrane
//!   ([`membrane`]) fills its logarithm in smoothly across the spot. The source keeps its
//!   texture; its color and brightness come from the target's surroundings. Working on the
//!   logarithm keeps the result positive, and the texture of a bright source is scaled down,
//!   not shifted below black, when it lands in a dark area.
//!
//! [`auto_source`] picks a source for a spot placed without one: the nearby patch whose
//! surroundings and texture match the target's surroundings best.
//!
//! The crate knows nothing about the pipeline: it works on whatever frame it is given, fit
//! preview or full size, and resolves the recipe's normalized coordinates against it.
//!
//! # Pixel mapping
//!
//! As for masks (`rohditor-mask`): a recipe point `(x, y)` is pixel position
//! `(x * width, y * height)`, pixel centres sit at `+0.5`, and the radius is in units of the
//! long edge. The source offset is rounded to whole pixels, so the source's texture is copied
//! without resampling. Source pixels outside the frame repeat its edge.

#![cfg_attr(test, allow(clippy::unwrap_used))]

mod apply;
mod auto_source;
mod membrane;
mod spot;
#[cfg(test)]
mod test_support;

pub use apply::{HEAL_LOG_OFFSET, apply_spots, scratch_bytes};
pub use auto_source::auto_source;
pub use spot::{PlacedSpot, place_spots};

use rohditor_mask::MaskError;
use thiserror::Error;

/// Bump when the output of [`apply_spots`] changes for the same spots.
pub const RETOUCH_ALGORITHM_VERSION: u16 = 1;

/// Why the spots could not be applied.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum RetouchError {
    #[error("retouch was cancelled")]
    Cancelled,
    /// A spot's stroke could not be rasterized at this frame size.
    #[error(transparent)]
    Mask(#[from] MaskError),
}
