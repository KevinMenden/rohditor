//! Shared GPU color processing for native preview and headless export.
//!
//! RAW decoding remains in `rohditor-core`; its immutable u16 mosaic is the
//! reference and recovery source. Bounded GPU sensor normalization and its
//! Off/Clip/Opposed highlight methods feed GPU demosaic and optional capture
//! without an image readback (Opposed downloads only its quarter-resolution
//! cell grid for the region step). Preview and export use this sensor path for supported
//! methods, with observable CPU recovery owned by the application. Camera-native f32 planes stay
//! resident after optional bounded capture sharpening; optics and exact area
//! reduction execute from the same tiled
//! source without a camera-RGB readback. Preview and export share f32 color
//! kernels. Export evaluates optics and color in bounded bands, quantizes
//! directly to 8/16-bit integers, and returns only codec-independent final
//! pixels for CPU encoding and transactional writes. Fit preview retains a
//! reduced camera-native source, while Source 1:1 develops directly into its
//! display texture. A legacy converted
//! [`rohditor_core::DemosaicedBase`] upload remains available for lower-level
//! callers. Normal interaction never reads the display result back to CPU
//! memory, unless the frontend cannot sample the device and shows copies.

mod adapter;
pub use adapter::{request_hardware_adapter, request_hardware_device};
mod capabilities;
mod error_scopes;
// Full-quality export. It shares the preview's source provenance, uniform preparation and
// LUT owners, and its facade is independent of presentation: it accepts any wgpu device.
mod export;
mod export_fallback;
mod export_log;
pub use export_fallback::{
    ExportBackend, ExportRender, ExportRenderError, ExportRequest, FallbackExporter, GainMapRender,
};
mod memory;
pub use memory::{GpuMemoryReservations, gpu_memory_reservations};
mod capture;
mod clipping;
mod histogram;
mod local_detail;
pub use local_detail::full_resolution_detail_variants;
mod lut;
mod masks;
pub use capture::{CaptureMetrics, GpuCaptureProcessor, GpuCaptureResult};
pub use clipping::{ClippingTints, GpuClippingOverlay};
pub use histogram::GpuHistogramPending;
mod presence;
mod preview;
mod retouch;
mod sensor;
mod shaders;
mod spatial;

pub use retouch::GpuRetouchProcessor;

pub use export::{GpuExportProcessor, GpuExportResult, GpuGainMapResult};
pub use spatial::{
    GpuCapturedSource, GpuSpatialFullSource, GpuSpatialPreview, GpuSpatialProcessor, SpatialMetrics,
};

pub use capabilities::GpuCapabilities;
pub use preview::{
    GpuDisplayReadback, GpuDisplayReadbackPending, GpuExtendedFrame, GpuPreviewFrame,
    GpuPreviewProcessor, GpuPreviewSource, GpuPreviewUpload,
};
pub use sensor::{
    DemosaicMetrics, GpuDevelopedSource, GpuHighlightedMosaic, GpuNormalizedMosaic,
    GpuSensorCameraSource, GpuSensorNoise, GpuSensorProcessor, HighlightMetrics, SensorMetrics,
};

use thiserror::Error;

/// Failure while creating, uploading, or executing GPU color processing.
#[derive(Debug, Error)]
pub enum GpuPreviewError {
    /// CPU-side preparation was superseded before an upload was submitted.
    #[error("GPU processing was cancelled")]
    Cancelled,

    /// The frontend's shared device cannot perform the required texture operations.
    #[error("the selected wgpu device cannot support GPU processing: {reason}")]
    Unsupported { reason: String },

    /// This image and recipe do not fit: the GPU or CPU working-set budget, or a buffer or
    /// dispatch limit of the device. The device is healthy: this is a routing answer (run it
    /// on the CPU), not a reason to discard GPU state the way a device failure is.
    #[error("GPU work does not fit: {reason}")]
    OverBudget { reason: String },

    /// A preview dimension cannot be represented by the selected device.
    #[error("GPU image dimensions {width}x{height} are not supported: {reason}")]
    InvalidDimensions {
        width: usize,
        height: usize,
        reason: String,
    },

    /// The caller attempted to apply a recipe to a base made with a different
    /// white-balance selection.
    #[error("GPU source does not match the recipe: {reason}")]
    BaseMismatch { reason: String },

    /// The recipe contains stages that this GPU backend does not implement.
    #[error("GPU processing does not support these edits: {reason}")]
    UnsupportedEdits { reason: String },

    /// Waiting for already-submitted GPU work failed.
    #[error("GPU queue synchronization failed: {reason}")]
    Synchronization { reason: String },

    /// The core recipe or image state is invalid for the GPU boundary.
    #[error("GPU processing input is invalid: {reason}")]
    InvalidInput { reason: String },

    /// A test-only or diagnostics-only readback operation failed.
    #[error("GPU readback failed: {reason}")]
    Readback { reason: String },
}

/// Reading a mapped buffer back failed (wgpu 31 reports this instead of panicking).
impl From<wgpu::MapRangeError> for GpuPreviewError {
    fn from(error: wgpu::MapRangeError) -> Self {
        Self::Readback {
            reason: error.to_string(),
        }
    }
}

impl GpuPreviewError {
    /// Whether this is a per-recipe routing answer (run it on the CPU) rather than a device
    /// failure. Routing answers must not discard the device or its processors.
    #[must_use]
    pub fn is_routing(&self) -> bool {
        matches!(
            self,
            Self::UnsupportedEdits { .. } | Self::OverBudget { .. }
        )
    }
}

#[cfg(test)]
mod test_support;

/// Detail contract with only capture sharpening, for tests of that step.
#[cfg(test)]
pub(crate) fn capture_only_contract(
    settings: rohditor_edit::CaptureSharpening,
    ceilings: [f32; 3],
) -> Result<rohditor_core::DetailContract, rohditor_core::PipelineError> {
    rohditor_core::CaptureSharpeningContract::new(settings, ceilings)
        .map(rohditor_core::DetailContract::capture_only)
}

#[cfg(test)]
mod tests {
    use super::GpuPreviewError;

    #[test]
    fn only_unsupported_edits_and_over_budget_are_routing_answers() {
        let reason = || String::from("x");
        assert!(GpuPreviewError::UnsupportedEdits { reason: reason() }.is_routing());
        assert!(GpuPreviewError::OverBudget { reason: reason() }.is_routing());
        assert!(!GpuPreviewError::Unsupported { reason: reason() }.is_routing());
        assert!(!GpuPreviewError::Cancelled.is_routing());
    }
}
