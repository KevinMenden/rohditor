//! Recipe-independent pipeline options, render results, and the description
//! of a completed spatial preparation.

use super::memory::MemoryEstimate;
use super::neural_frame::neural_denoise_matches;
use super::timings::StageTimings;
use crate::analysis::Histogram;
use crate::color::{CameraCalibration, CameraProfileKey};
use crate::highlight::HighlightDiagnostics;
use crate::{ExportImage, GamutMappingDiagnostics};
use rohditor_demosaic::DemosaicAlgorithm;
use rohditor_edit::{CameraProfileSelection, EditRecipe, HighlightAdjustments, WhiteBalance};
use rohditor_image::{DisplayRgbImage, Orientation};
use rohditor_optics::{OpticsExecution, OpticsProvenance};
use std::sync::Arc;

/// Default longest edge of an interactively developed preview.
pub const DEFAULT_PREVIEW_LONG_EDGE: usize = 2_560;

/// Sensor crop selected before normalization.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum RawCropPolicy {
    ActiveArea,
    #[default]
    Recommended,
}

/// Explicit output clipping/gamut policy. Both map into the gamut of the
/// output color space: sRGB for previews, and Display P3 for an export in
/// [`crate::ExportColorSpace::DisplayP3`]. The names predate the P3 option.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum OutputPolicy {
    /// Hard-clip each channel to the output gamut.
    #[default]
    ClipToSrgb,
    /// Chroma Compress (OKLCH, hue and lightness kept) into the output gamut.
    ChromaCompressToSrgb,
}

impl OutputPolicy {
    #[must_use]
    pub const fn display_name(self) -> &'static str {
        match self {
            Self::ClipToSrgb => "Clip to sRGB",
            Self::ChromaCompressToSrgb => "Chroma compress to sRGB",
        }
    }

    #[must_use]
    pub const fn algorithm_version(self) -> Option<u16> {
        match self {
            Self::ClipToSrgb => None,
            Self::ChromaCompressToSrgb => Some(rohditor_color::CHROMA_COMPRESS_ALGORITHM_VERSION),
        }
    }
}

/// Stable options that are not edits to the image itself.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct RenderOptions {
    pub raw_crop_policy: RawCropPolicy,
    pub demosaic: DemosaicAlgorithm,
    pub output_policy: OutputPolicy,
}

/// Resolution and processing choices for an interactive CPU preview.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PreviewOptions {
    pub render: RenderOptions,
    pub max_long_edge: usize,
}

impl Default for PreviewOptions {
    fn default() -> Self {
        Self {
            render: RenderOptions::default(),
            max_long_edge: DEFAULT_PREVIEW_LONG_EDGE,
        }
    }
}

/// Resolved optics state at the backend-neutral spatial boundary.
#[derive(Debug, Clone, PartialEq)]
pub enum SpatialOptics {
    Off,
    Enabled(Box<OpticsExecution>),
    /// Already applied to the pixels of the source this describes (an
    /// executor baked optics in before defringe): nothing left to execute.
    Applied(Box<OpticsProvenance>),
}

impl SpatialOptics {
    #[must_use]
    pub fn execution(&self) -> Option<&OpticsExecution> {
        match self {
            Self::Off | Self::Applied(_) => None,
            Self::Enabled(execution) => Some(execution.as_ref()),
        }
    }

    #[must_use]
    pub fn provenance(&self) -> Option<&OpticsProvenance> {
        match self {
            Self::Off => None,
            Self::Enabled(execution) => Some(execution.provenance()),
            Self::Applied(provenance) => Some(provenance),
        }
    }
}

/// In-process identity retained by recipe variants, without retaining pixels.
#[derive(Debug, Clone, Default)]
pub(super) struct CameraSourceIdentity(Arc<()>);

impl PartialEq for CameraSourceIdentity {
    fn eq(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.0, &other.0)
    }
}

/// Pixel-storage-independent description of capture completion, optics, and
/// exact preview reduction. It contains no GPU handles and is also consumed by
/// the CPU reference path.
#[derive(Debug, Clone, PartialEq)]
pub struct SpatialCompletionDescription {
    pub(super) source_identity: CameraSourceIdentity,
    pub(super) source_dimensions: (usize, usize),
    pub(super) target_dimensions: (usize, usize),
    pub(super) optics: SpatialOptics,
    pub(super) area_reduction: crate::AreaReductionPlan,
    pub(super) calibration: CameraCalibration,
    pub(super) source_orientation: Orientation,
    pub(super) profile_selection: CameraProfileSelection,
    pub(super) camera_profile: CameraProfileKey,
    pub(super) highlight_adjustments: HighlightAdjustments,
    pub(super) highlight_white_balance: WhiteBalance,
    pub(super) highlight_diagnostics: HighlightDiagnostics,
    pub(super) detail: Option<crate::DetailProvenance>,
    /// Neural denoise strength of the pixels; `None` without the neural demosaic.
    pub(super) neural_denoise: Option<f32>,
    pub(super) defringe: Option<crate::DefringeProvenance>,
    /// Optics and defringe are already part of the pixels this describes.
    pub(super) defringe_baked: bool,
    pub(super) preparation_timings: StageTimings,
    pub(super) decoded_raw_bytes: usize,
    pub(super) normalized_mosaic_bytes: usize,
    pub(super) highlight_scratch_bytes: usize,
}

impl SpatialCompletionDescription {
    /// Whether these descriptions originate from the same immutable camera
    /// source. Matching dimensions and calibration alone cannot establish this.
    #[must_use]
    pub fn shares_camera_source(&self, other: &Self) -> bool {
        self.source_identity == other.source_identity
    }

    #[must_use]
    pub const fn source_dimensions(&self) -> (usize, usize) {
        self.source_dimensions
    }

    #[must_use]
    pub const fn target_dimensions(&self) -> (usize, usize) {
        self.target_dimensions
    }

    #[must_use]
    pub const fn optics(&self) -> &SpatialOptics {
        &self.optics
    }

    #[must_use]
    pub const fn area_reduction(&self) -> &crate::AreaReductionPlan {
        &self.area_reduction
    }

    #[must_use]
    pub const fn calibration(&self) -> &CameraCalibration {
        &self.calibration
    }

    #[must_use]
    pub const fn source_orientation(&self) -> Orientation {
        self.source_orientation
    }

    #[must_use]
    pub const fn profile_selection(&self) -> &CameraProfileSelection {
        &self.profile_selection
    }

    #[must_use]
    pub fn camera_profile_key(&self) -> &CameraProfileKey {
        &self.camera_profile
    }

    #[must_use]
    pub const fn highlight_adjustments(&self) -> HighlightAdjustments {
        self.highlight_adjustments
    }

    #[must_use]
    pub const fn highlight_white_balance(&self) -> WhiteBalance {
        self.highlight_white_balance
    }

    #[must_use]
    pub const fn highlight_diagnostics(&self) -> HighlightDiagnostics {
        self.highlight_diagnostics
    }

    #[must_use]
    pub const fn detail(&self) -> Option<crate::DetailProvenance> {
        self.detail
    }

    /// Neural denoise strength of the pixels; `None` without the neural demosaic.
    #[must_use]
    pub const fn neural_denoise(&self) -> Option<f32> {
        self.neural_denoise
    }

    /// Whether the described pixels have the recipe's detail stage and neural
    /// denoise strength.
    #[must_use]
    pub fn matches_capture_recipe(&self, recipe: &EditRecipe) -> bool {
        self.detail == crate::DetailProvenance::for_recipe(recipe)
            && neural_denoise_matches(self.neural_denoise, recipe)
    }

    /// This description for pixels that went through optics and any defringe
    /// already (see [`SpatialOptics::Applied`]), as an executor that bakes
    /// them into its source produces them.
    #[must_use]
    pub fn with_optics_baked(mut self) -> Self {
        if let SpatialOptics::Enabled(execution) = &self.optics {
            self.optics = SpatialOptics::Applied(Box::new(execution.provenance().clone()));
        }
        self.defringe_baked = true;
        self
    }

    /// Whether the source still has to be defringed (after optics) before
    /// reduction or development.
    #[must_use]
    pub const fn defringe_pending(&self) -> bool {
        self.defringe.is_some() && !self.defringe_baked
    }

    /// The defringe step the spatial stage will run, if any.
    #[must_use]
    pub const fn defringe(&self) -> Option<crate::DefringeProvenance> {
        self.defringe
    }

    #[must_use]
    pub const fn preparation_timings(&self) -> StageTimings {
        self.preparation_timings
    }

    #[must_use]
    pub const fn decoded_raw_bytes(&self) -> usize {
        self.decoded_raw_bytes
    }

    #[must_use]
    pub const fn normalized_mosaic_bytes(&self) -> usize {
        self.normalized_mosaic_bytes
    }

    #[must_use]
    pub const fn highlight_scratch_bytes(&self) -> usize {
        self.highlight_scratch_bytes
    }
}

/// A completed CPU render and its diagnostics.
#[derive(Debug)]
pub struct RenderResult {
    pub image: DisplayRgbImage<u8>,
    pub histogram: Histogram,
    pub timings: StageTimings,
    pub highlight_diagnostics: HighlightDiagnostics,
    pub detail: Option<crate::DetailProvenance>,
    pub output_gamut_diagnostics: GamutMappingDiagnostics,
    /// Compatibility projection for Clip-only callers.
    pub highlight_stats: crate::ClipStats,
    pub optics_provenance: Option<OpticsProvenance>,
    pub memory: MemoryEstimate,
}

/// A full-resolution export render and its processing diagnostics.
#[derive(Debug)]
pub struct ExportRenderResult {
    pub image: ExportImage,
    pub timings: StageTimings,
    pub highlight_diagnostics: HighlightDiagnostics,
    pub detail: Option<crate::DetailProvenance>,
    pub output_gamut_diagnostics: GamutMappingDiagnostics,
    /// Compatibility projection for Clip-only callers.
    pub highlight_stats: crate::ClipStats,
    pub optics_provenance: Option<OpticsProvenance>,
    pub memory: MemoryEstimate,
}
