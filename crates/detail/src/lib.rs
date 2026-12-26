//! Shared detail filters on single-channel `f32` planes.
//!
//! Noise reduction, false-color suppression, defringe and output sharpening
//! all need the same few building blocks: a wavelet decomposition, a median,
//! a Gaussian and a noise estimate. This crate provides them without knowing
//! anything about RAW metadata, edit recipes or UI state.

#![cfg_attr(test, allow(clippy::unwrap_used))]

mod atrous;
mod defringe;
mod denoise;
mod false_color;
mod gaussian;
mod median;
mod noise;
mod output_sharpen;
mod planes;
mod presence;
#[cfg(test)]
mod test_support;

pub use atrous::{Decomposition, atrous_decompose, atrous_halo, edge_avoiding_decompose};
pub use defringe::{
    COVERAGE_RADIUS, DEFRINGE_HALO, DILATE_RADIUS, EDGE_FRACTION, FRINGE_COVERAGE, FringeColor,
    FringeRemoval, HUE_ROLLOFF, LOCAL_MAX_RADIUS, NEIGHBOURHOOD_RADIUS, NEUTRAL_SATURATION,
    NOISE_SIGMAS, OBJECT_COVERAGE, TRUSTED_SATURATION, defringe_scratch_bytes, remove_fringes,
};
pub use denoise::{
    CHROMA_HALO, CHROMA_LEVELS, CHROMA_RANGE_SIGMAS, ChromaDenoise, ChromaLevel, LUMA_FLOOR,
    LUMA_HALO, LUMA_LEVELS, LUMA_MAX_GAIN, LUMA_SIGNAL_FLOOR, LUMA_WINDOW_RADIUS, LumaDenoise,
    LumaLevel, NoiseProfiles, chroma_levels, chroma_scratch_bytes, denoise_chroma, denoise_luma,
    estimate_luma_noise, estimate_luma_noise_sampled, estimate_noise_profiles,
    estimate_noise_profiles_sampled, luma_levels, luma_noise_scratch_bytes, luma_scratch_bytes,
    noise_profiles_scratch_bytes, noise_sample_rows,
};
pub use false_color::{
    FalseColor, false_color_halo, false_color_scratch_bytes, suppress_false_color,
};
pub use gaussian::{gaussian_blur, gaussian_kernel};
pub use median::{median3, median5};
pub use noise::{NoiseProfile, estimate_noise};
pub use output_sharpen::{OutputSharpen, output_sharpen_scratch_bytes, sharpen_output};
pub use planes::{OpponentPlanes, Plane, luma_plane, merge_opponent, split_opponent};
pub use presence::{
    BandBlur, HazeGrid, LocalPresence, Presence, PresenceSizes, apply_presence,
    presence_scratch_bytes,
};

use rohditor_image::ImageError;
use thiserror::Error;

/// Cancellation contract shared with callers that run detail filters in a
/// background worker. Checked once per row, so latency is one row of work.
pub trait CancellationCheck: Sync {
    fn is_cancelled(&self) -> bool;
}

impl<F> CancellationCheck for F
where
    F: Fn() -> bool + Sync,
{
    fn is_cancelled(&self) -> bool {
        self()
    }
}

/// A [`CancellationCheck`] that never cancels.
#[derive(Debug, Clone, Copy, Default)]
pub struct NeverCancelled;

impl CancellationCheck for NeverCancelled {
    fn is_cancelled(&self) -> bool {
        false
    }
}

#[derive(Debug, Error, PartialEq)]
pub enum DetailError {
    #[error("detail processing was cancelled")]
    Cancelled,
    #[error("plane dimensions {width}x{height} overflow or are empty")]
    InvalidDimensions { width: usize, height: usize },
    #[error("plane data has {actual} samples but {width}x{height} needs {expected}")]
    DataLength {
        width: usize,
        height: usize,
        expected: usize,
        actual: usize,
    },
    #[error("planes must have equal dimensions")]
    DimensionMismatch,
    #[error("invalid parameter {name}: {value}")]
    InvalidParameter { name: &'static str, value: f32 },
    #[error(transparent)]
    Image(#[from] ImageError),
}

/// Fold `index` into `0..length` by reflecting about the outer pixel
/// boundary (the edge pixel is repeated), also for 1-pixel planes.
pub(crate) fn mirror(index: isize, length: usize) -> usize {
    let period = (length * 2) as isize;
    let folded = index.rem_euclid(period) as usize;
    if folded < length {
        folded
    } else {
        length * 2 - 1 - folded
    }
}

/// Run `fill(y, row)` for every output row in parallel, honouring
/// cancellation per row. Returns `Cancelled` if any row was skipped.
pub(crate) fn for_each_row(
    out: &mut [f32],
    width: usize,
    cancellation: &dyn CancellationCheck,
    fill: impl Fn(usize, &mut [f32]) + Sync,
) -> Result<(), DetailError> {
    use rayon::prelude::*;
    out.par_chunks_mut(width).enumerate().for_each(|(y, row)| {
        if !cancellation.is_cancelled() {
            fill(y, row);
        }
    });
    if cancellation.is_cancelled() {
        Err(DetailError::Cancelled)
    } else {
        Ok(())
    }
}
