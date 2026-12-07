//! The diagnostics a preview worker reports with a finished preview.

use rohditor_core::{
    CorrectionComponents, GamutMappingDiagnostics, HighlightDiagnostics, MemoryEstimate,
    OpticsProvenance, RenderResult, StageTimings,
};
use rohditor_demosaic::DemosaicAlgorithm;

use super::{PreviewBackend, PreviewResolution};
use crate::preview_cache::PreviewCacheHits;

#[derive(Debug, Clone, Copy)]
pub struct WorkerPreviewDiagnostics {
    pub sensor_gpu: bool,
    pub backend: PreviewBackend,
    pub resolution: PreviewResolution,
    pub algorithm: DemosaicAlgorithm,
    pub cache_hits: PreviewCacheHits,
    pub timings: StageTimings,
    pub highlight_diagnostics: HighlightDiagnostics,
    pub detail: Option<rohditor_core::DetailProvenance>,
    pub capture_cpu_recovery: bool,
    pub output_gamut_diagnostics: Option<GamutMappingDiagnostics>,
    pub memory: MemoryEstimate,
    pub cache_resident_bytes: usize,
    pub workspace_reused: bool,
    pub optics_applied: Option<CorrectionComponents>,
    pub optics_used_infinity_distance_fallback: bool,
    pub optics_scale: Option<f32>,
}

impl WorkerPreviewDiagnostics {
    /// Diagnostics of a preview that has not measured anything yet: every timing, size and
    /// provenance field is empty. Fill in what the producing path knows with the `with_*`
    /// methods or by assigning fields; this is the only place that lists every field.
    pub(crate) fn new(
        backend: PreviewBackend,
        resolution: PreviewResolution,
        algorithm: DemosaicAlgorithm,
        cache_hits: PreviewCacheHits,
    ) -> Self {
        Self {
            sensor_gpu: false,
            backend,
            resolution,
            algorithm,
            cache_hits,
            timings: StageTimings::default(),
            highlight_diagnostics: HighlightDiagnostics::Off,
            detail: None,
            capture_cpu_recovery: false,
            output_gamut_diagnostics: None,
            memory: MemoryEstimate::default(),
            cache_resident_bytes: 0,
            workspace_reused: false,
            optics_applied: None,
            optics_used_infinity_distance_fallback: false,
            optics_scale: None,
        }
    }

    /// Take what a CPU render measured: timings, highlight, detail, gamut, memory and optics.
    pub(crate) fn with_render_result(mut self, result: &RenderResult) -> Self {
        self.timings = result.timings;
        self.highlight_diagnostics = result.highlight_diagnostics;
        self.detail = result.detail;
        self.output_gamut_diagnostics = Some(result.output_gamut_diagnostics);
        self.memory = result.memory;
        self.with_optics(result.optics_provenance.as_ref())
    }

    /// Record what the optics stage did; `None` means it did not run.
    pub(crate) fn with_optics(mut self, provenance: Option<&OpticsProvenance>) -> Self {
        self.optics_applied = provenance.map(|value| value.applied);
        self.optics_used_infinity_distance_fallback =
            provenance.is_some_and(|value| value.used_infinity_distance_fallback);
        self.optics_scale = provenance.map(|value| value.scale);
        self
    }
}
