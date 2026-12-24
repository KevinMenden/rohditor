//! RAW-domain highlight handling for normalized Bayer mosaics.
//!
//! This crate deliberately knows nothing about RAW metadata, edit recipes, or
//! UI state. It receives already-normalized camera samples and validated
//! channel levels, then applies the selected RAW-stage operation in place.

mod cells;
mod clip;
mod detect;
mod interior_evidence;
mod opposed;
mod region_correction;
mod region_tables;
mod regions;
mod support;
mod trimmed_mean;

pub use clip::{ClipOutput, clip, clip_cancellable};
pub use detect::{
    detect_clipping, detect_clipping_cancellable, detect_opposed, detect_opposed_cancellable,
};
pub use opposed::{opposed_scratch_bytes, reconstruct_opposed, reconstruct_opposed_cancellable};
pub use region_tables::{
    BorderCorrection, OPPOSED_SLOTS_PER_REGION, OpposedCellGrid, OpposedRegionTables,
    opposed_cell_grid, opposed_region_tables,
};

/// Fixed safety margin between nominal white and the highest level the
/// detection predicate may use (issue #64). Many sensors clip a little
/// below the metadata white level, so a sample just below 1.0 can already
/// have lost data. Callers resolve effective detection levels and Clip
/// ceilings as `threshold * DETECTION_SAFETY_MARGIN`, mirroring
/// darktable's `0.987 x clip`.
pub const DETECTION_SAFETY_MARGIN: f32 = 0.987;

/// Version of the deterministic Opposed estimator used in recipe/cache
/// identities. Numerical contract changes must increment this value.
/// v2: suspected sites that reconstruction did not raise are lowered to an
/// optional WB-aware neutral ceiling (issue #65).
/// v3: region-aware correction from clipped-region border rings with an
/// image-wide fallback, blended with the local search (issue #66).
/// v4: detection levels carry the fixed [`DETECTION_SAFETY_MARGIN`] (issue #64).
/// v5: channel ratios instead of additive offsets, estimates below the sample
/// keep the sample, and fully blown cells become `neutral_white` (issue #408).
pub const OPPOSED_ALGORITHM_VERSION: u8 = 5;

/// Version of the deterministic Clip operation used in backend/cache identities.
/// Numerical contract changes must increment this value.
/// v2: WB-aware ceilings carry the fixed [`DETECTION_SAFETY_MARGIN`] (issue #64).
pub const CLIP_ALGORITHM_VERSION: u8 = 2;

use rohditor_image::ImageError;
use thiserror::Error;

/// Effective pre-white-balance ceilings for normalized red, green, and blue
/// CFA sites.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ChannelClipLevels {
    pub red: f32,
    pub green: f32,
    pub blue: f32,
}

impl ChannelClipLevels {
    #[must_use]
    pub const fn for_color(self, color: rohditor_image::CfaColor) -> f32 {
        match color {
            rohditor_image::CfaColor::Red => self.red,
            rohditor_image::CfaColor::Green => self.green,
            rohditor_image::CfaColor::Blue => self.blue,
        }
    }

    pub(crate) fn validate(self) -> Result<(), HighlightError> {
        for (channel, value) in [
            ("red", self.red),
            ("green", self.green),
            ("blue", self.blue),
        ] {
            if !value.is_finite() || value <= 0.0 {
                return Err(HighlightError::InvalidLevel { channel, value });
            }
        }
        Ok(())
    }

    pub(crate) fn for_channel(self, channel: usize) -> f32 {
        match channel {
            0 => self.red,
            1 => self.green,
            2 => self.blue,
            _ => unreachable!("Bayer channel index is always in range"),
        }
    }
}

/// Camera-native thresholds used to classify samples that may have lost
/// highlight information. These levels intentionally do not contain active
/// white-balance gains; Opposed runs before white balance.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ChannelDetectionLevels {
    pub red: f32,
    pub green: f32,
    pub blue: f32,
}

impl ChannelDetectionLevels {
    #[must_use]
    pub const fn for_color(self, color: rohditor_image::CfaColor) -> f32 {
        match color {
            rohditor_image::CfaColor::Red => self.red,
            rohditor_image::CfaColor::Green => self.green,
            rohditor_image::CfaColor::Blue => self.blue,
        }
    }

    pub(crate) fn validate(self) -> Result<(), HighlightError> {
        for (channel, value) in [
            ("red", self.red),
            ("green", self.green),
            ("blue", self.blue),
        ] {
            if !value.is_finite() || value <= 0.0 {
                return Err(HighlightError::InvalidLevel { channel, value });
            }
        }
        Ok(())
    }

    pub(crate) fn for_channel(self, channel: usize) -> f32 {
        match channel {
            0 => self.red,
            1 => self.green,
            2 => self.blue,
            _ => unreachable!("Bayer channel index is always in range"),
        }
    }
}

/// Fully resolved highlight operation, independent of recipe and RAW metadata.
///
/// Core resolves recipe controls and white-balance-dependent Clip ceilings into
/// this type once. CPU and future GPU executors can then consume exactly the
/// same channel levels without interpreting edit settings themselves.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum HighlightExecution {
    Off,
    Clip(ChannelClipLevels),
    Opposed(OpposedOptions),
}

/// Method-tagged result of a resolved highlight operation.
#[derive(Debug, PartialEq)]
pub enum HighlightExecutionOutput {
    Off(rohditor_image::MosaicImage<f32>),
    Clip(ClipOutput),
    Opposed(OpposedOutput),
}

impl HighlightExecution {
    #[must_use]
    pub const fn stable_name(self) -> &'static str {
        match self {
            Self::Off => "off",
            Self::Clip(_) => "clip",
            Self::Opposed(_) => "opposed",
        }
    }

    /// Version of the selected pixel-producing method, if any.
    #[must_use]
    pub const fn algorithm_version(self) -> Option<u8> {
        match self {
            Self::Off => None,
            Self::Clip(_) => Some(CLIP_ALGORITHM_VERSION),
            Self::Opposed(_) => Some(OPPOSED_ALGORITHM_VERSION),
        }
    }

    /// Execute the resolved operation without any recipe or metadata access.
    pub fn apply_cancellable(
        self,
        mosaic: rohditor_image::MosaicImage<f32>,
        cancellation: &dyn CancellationCheck,
    ) -> Result<HighlightExecutionOutput, HighlightError> {
        match self {
            Self::Off => {
                checkpoint(cancellation)?;
                Ok(HighlightExecutionOutput::Off(mosaic))
            }
            Self::Clip(levels) => {
                clip_cancellable(mosaic, levels, cancellation).map(HighlightExecutionOutput::Clip)
            }
            Self::Opposed(options) => {
                reconstruct_opposed_cancellable(mosaic, options, cancellation)
                    .map(HighlightExecutionOutput::Opposed)
            }
        }
    }
}

/// Configuration for Opposed / local-inpainting reconstruction.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct OpposedOptions {
    pub detection_levels: ChannelDetectionLevels,
    /// Camera-native (pre-WB) samples of the white that fully blown cells are
    /// set to, computed from the as-shot white balance by the caller;
    /// `None` leaves them as they are. After the as-shot balance all three
    /// channels are equal, at the level where the last channel of a neutral
    /// object clips. No channel is below its detection level.
    ///
    /// Because the white derives from as-shot metadata (constant per file)
    /// and never from the recipe, a big user white-balance change can leave a
    /// slight tint in fully blown areas — the same trade-off the demosaic
    /// stage documents for `demosaic_balance` in `rohditor-core`.
    pub neutral_white: Option<ChannelClipLevels>,
}

/// Counts produced by Opposed / local-inpainting reconstruction.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct OpposedStats {
    pub suspected_clipped_sites: usize,
    pub reconstructed_sites: usize,
    /// Sites strictly *raised* by an applied estimate. Neutralisation is
    /// counted separately in [`Self::neutralised_sites`] (issue #65).
    pub changed_sites: usize,
    pub fallback_sites: usize,
    pub fully_unsupported_sites: usize,
    /// Fully unsupported sites moved to the `neutral_white`; zero when the
    /// option is `None`.
    pub neutralised_sites: usize,
    pub suspected_by_channel: [usize; 3],
}

impl OpposedStats {
    pub(crate) fn add_assign(&mut self, other: Self) {
        self.suspected_clipped_sites += other.suspected_clipped_sites;
        self.reconstructed_sites += other.reconstructed_sites;
        self.changed_sites += other.changed_sites;
        self.fallback_sites += other.fallback_sites;
        self.fully_unsupported_sites += other.fully_unsupported_sites;
        self.neutralised_sites += other.neutralised_sites;
        for (target, source) in self
            .suspected_by_channel
            .iter_mut()
            .zip(other.suspected_by_channel)
        {
            *target += source;
        }
    }
}

/// Output of Opposed / local-inpainting reconstruction.
#[derive(Debug, PartialEq)]
pub struct OpposedOutput {
    pub mosaic: rohditor_image::MosaicImage<f32>,
    pub stats: OpposedStats,
}

/// Counts produced by the fused Clip pass.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct ClipStats {
    pub affected_sites: usize,
    pub changed_sites: usize,
    pub nominal_over_white_sites: usize,
    pub affected_by_channel: [usize; 3],
}

impl ClipStats {
    pub(crate) fn add_assign(&mut self, other: Self) {
        self.affected_sites += other.affected_sites;
        self.changed_sites += other.changed_sites;
        self.nominal_over_white_sites += other.nominal_over_white_sites;
        for (target, source) in self
            .affected_by_channel
            .iter_mut()
            .zip(other.affected_by_channel)
        {
            *target += source;
        }
    }
}

/// A materialized affected-site mask for diagnostics and tests.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ClippingMask {
    width: usize,
    height: usize,
    row_stride: usize,
    data: Vec<bool>,
}

impl ClippingMask {
    pub(crate) fn new(width: usize, height: usize, row_stride: usize, data: Vec<bool>) -> Self {
        Self {
            width,
            height,
            row_stride,
            data,
        }
    }

    #[must_use]
    pub const fn width(&self) -> usize {
        self.width
    }

    #[must_use]
    pub const fn height(&self) -> usize {
        self.height
    }

    #[must_use]
    pub const fn row_stride(&self) -> usize {
        self.row_stride
    }

    #[must_use]
    pub fn data(&self) -> &[bool] {
        &self.data
    }

    #[must_use]
    pub fn get(&self, x: usize, y: usize) -> Option<bool> {
        (x < self.width && y < self.height).then(|| self.data[y * self.row_stride + x])
    }
}

/// Cancellation contract shared with callers that run highlight processing in
/// a background worker.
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

/// Errors returned before or during normalized-mosaic highlight processing.
#[derive(Debug, Error, PartialEq)]
pub enum HighlightError {
    #[error("highlight processing was cancelled")]
    Cancelled,

    #[error("invalid {channel} highlight level {value}; levels must be finite and positive")]
    InvalidLevel { channel: &'static str, value: f32 },

    #[error("highlight processing received a non-finite sample at ({x}, {y})")]
    NonFiniteSample { x: usize, y: usize },

    #[error(transparent)]
    Image(#[from] ImageError),
}

pub(crate) fn checkpoint(cancellation: &dyn CancellationCheck) -> Result<(), HighlightError> {
    if cancellation.is_cancelled() {
        Err(HighlightError::Cancelled)
    } else {
        Ok(())
    }
}
