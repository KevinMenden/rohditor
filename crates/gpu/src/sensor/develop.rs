//! Shared RAW-to-resident-camera entry point for preview and export.
use rohditor_core::{
    CancellationToken, CpuPipeline, HighlightDiagnostics, PreviewOptions, SensorCameraMetadata,
    SpatialCompletionDescription, StageTimings,
};
use rohditor_demosaic::DemosaicAlgorithm;
use rohditor_edit::EditRecipe;
use rohditor_raw::RawFrame;

use super::{GpuSensorNoise, GpuSensorProcessor, normalize::invalid};
use crate::{GpuCapturedSource, GpuPreviewError, SpatialMetrics};

/// Camera planes developed from a RAW, up to the detail stage. A clone shares the planes.
#[derive(Clone)]
pub struct GpuDevelopedSource {
    pub(super) captured: GpuCapturedSource,
    pub(super) metadata: SensorCameraMetadata,
    pub(super) diagnostics: HighlightDiagnostics,
}

impl GpuDevelopedSource {
    pub fn captured(&self) -> &GpuCapturedSource {
        &self.captured
    }

    /// Reuse camera pixels only for the same immutable RAW and sensor/capture
    /// contracts. Optics, reduction, output geometry, and color may change.
    pub fn describe(
        &self,
        cpu: &CpuPipeline,
        frame: &RawFrame,
        recipe: &EditRecipe,
        options: PreviewOptions,
        cancellation: &CancellationToken,
    ) -> Result<SpatialCompletionDescription, GpuPreviewError> {
        let metadata = self
            .metadata
            .with_recipe(frame, recipe, options)
            .map_err(|error| GpuPreviewError::BaseMismatch {
                reason: error.to_string(),
            })?;
        cpu.describe_sensor_completion(
            &metadata,
            self.diagnostics,
            StageTimings::default(),
            cancellation,
        )
        .map_err(pipeline_error)
    }

    pub fn initial_description(&self) -> &SpatialCompletionDescription {
        &self.captured.description
    }
}

impl GpuSensorProcessor {
    /// Linear (already demosaiced) data has no GPU path yet; the CPU develops
    /// it and the GPU takes over at the spatial stages.
    pub fn supports(description: &rohditor_core::SensorDevelopmentDescription) -> bool {
        matches!(description.layout(), rohditor_core::SensorLayout::Mosaic(_))
            && matches!(
                description.demosaic().algorithm(),
                DemosaicAlgorithm::Bilinear
                    | DemosaicAlgorithm::MalvarHeCutler
                    | DemosaicAlgorithm::Rcd
                    | DemosaicAlgorithm::Amaze
            )
    }

    /// What `recipe` develops `frame` with, or why the GPU cannot.
    pub(super) fn supported_metadata(
        frame: &RawFrame,
        recipe: &EditRecipe,
        options: PreviewOptions,
    ) -> Result<SensorCameraMetadata, GpuPreviewError> {
        if let Some(reason) = rohditor_core::cpu_only_stage_reason(recipe) {
            return Err(GpuPreviewError::UnsupportedEdits {
                reason: reason.to_owned(),
            });
        }
        let metadata = SensorCameraMetadata::new(frame, recipe, options).map_err(pipeline_error)?;
        if !Self::supports(metadata.sensor()) {
            return Err(GpuPreviewError::UnsupportedEdits {
                reason: match metadata.sensor().layout() {
                    rohditor_core::SensorLayout::Linear(_) => {
                        "GPU sensor development does not support linear (already demosaiced) data"
                            .to_owned()
                    }
                    rohditor_core::SensorLayout::Mosaic(_) => format!(
                        "GPU sensor development does not support {} highlights with {} demosaic",
                        metadata.sensor().highlight_execution().stable_name(),
                        metadata.sensor().demosaic().stable_name()
                    ),
                },
            });
        }
        Ok(metadata)
    }

    /// Develop `frame` up to the detail stage of `recipe`. `noise` saves measuring the noise
    /// again when the same photo is developed with other detail settings.
    pub fn develop(
        &self,
        cpu: &CpuPipeline,
        frame: &RawFrame,
        recipe: &EditRecipe,
        options: PreviewOptions,
        noise: &mut GpuSensorNoise,
        cancellation: &CancellationToken,
    ) -> Result<(GpuDevelopedSource, SpatialMetrics), GpuPreviewError> {
        super::normalize::check_cancel(cancellation)?;
        let metadata = Self::supported_metadata(frame, recipe, options)?;
        let contract = metadata.detail_contract().map_err(pipeline_error)?;
        let (normalized, normalization) = self.normalize(
            frame,
            metadata.sensor().normalization().map_err(pipeline_error)?,
            cancellation,
        )?;
        let (highlighted, diagnostics, highlight) =
            self.apply_highlight(normalized, metadata.sensor(), cancellation)?;
        let (camera, demosaic) = noise.develop_with(&metadata, |noise| {
            self.demosaic_with_noise(
                highlighted,
                metadata.sensor(),
                &contract,
                noise,
                cancellation,
            )
        })?;
        // Generated capture tiles record their demosaic dispatch into the same
        // submission, so that time is reported under capture, not demosaic.
        let capture = demosaic.capture;
        let demosaic_time = demosaic.total.saturating_sub(capture.total);
        let timings = StageTimings {
            normalization: normalization.total,
            highlight_processing: highlight.total,
            highlight_clipping: highlight.total,
            demosaic: demosaic_time,
            total: normalization.total + highlight.total + demosaic_time,
            ..Default::default()
        };
        let description = cpu
            .describe_sensor_completion(&metadata, diagnostics, timings, cancellation)
            .map_err(pipeline_error)?;
        let metrics = SpatialMetrics {
            sensor_gpu: true,
            capture,
            upload: normalization.upload,
            uploaded_bytes: normalization.uploaded_bytes,
            readback_bytes: highlight.diagnostic_readback_bytes
                + demosaic.diagnostic_readback_bytes,
            estimated_gpu_bytes: normalization
                .estimated_gpu_bytes
                .max(highlight.estimated_gpu_bytes)
                .max(demosaic.estimated_gpu_bytes),
            submissions: normalization.submissions + highlight.submissions + demosaic.submissions,
            ..Default::default()
        };
        let captured = GpuCapturedSource {
            planes: std::sync::Arc::new(camera.planes),
            description,
            detail_contract: contract,
            uploaded_bytes: normalization.uploaded_bytes,
        };
        Ok((
            GpuDevelopedSource {
                captured,
                metadata,
                diagnostics,
            },
            metrics,
        ))
    }
}

pub(super) fn pipeline_error(error: rohditor_core::PipelineError) -> GpuPreviewError {
    if matches!(error, rohditor_core::PipelineError::Cancelled) {
        GpuPreviewError::Cancelled
    } else {
        invalid(&error.to_string())
    }
}
