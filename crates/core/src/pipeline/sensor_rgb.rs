//! The RAW stages before capture detail, shared by every full-resolution
//! path: a mosaic is normalized, highlight-handled and demosaiced; linear data
//! is only normalized.

use std::time::{Duration, Instant};

use super::memory::estimated_highlight_scratch_bytes;
use super::render::CpuPipeline;
use super::sensor::{SensorDevelopmentDescription, SensorLayout};
use crate::demosaic::{Demosaiced, demosaic_cancellable};
use crate::highlight::{HighlightDiagnostics, apply_cancellable as apply_highlight_cancellable};
use crate::{CancellationToken, PipelineError};
use rohditor_demosaic::DemosaicAlgorithm;
use rohditor_edit::EditRecipe;
use rohditor_raw::RawFrame;

/// Full-resolution camera RGB, with what producing it took.
pub(super) struct SensorRgb {
    pub demosaiced: Demosaiced,
    pub highlight_diagnostics: HighlightDiagnostics,
    pub normalized_bytes: usize,
    pub highlight_scratch_bytes: usize,
    pub normalization: Duration,
    pub highlight_processing: Duration,
    pub demosaic: Duration,
}

/// Develop `frame` to camera RGB as `sensor` describes. `measure_grain`
/// keeps the neural demosaic's grain (see [`Demosaiced`]).
pub(super) fn develop(
    pipeline: &CpuPipeline,
    frame: &RawFrame,
    recipe: &EditRecipe,
    sensor: &SensorDevelopmentDescription,
    measure_grain: bool,
    cancellation: &CancellationToken,
) -> Result<SensorRgb, PipelineError> {
    let normalization_started = Instant::now();
    let normalization = match sensor.layout() {
        SensorLayout::Linear(linear) => {
            let image = linear.normalize_full(frame, cancellation)?;
            return Ok(SensorRgb {
                demosaiced: Demosaiced { image, grain: None },
                highlight_diagnostics: HighlightDiagnostics::Off,
                normalized_bytes: linear.normalized_bytes()?,
                highlight_scratch_bytes: 0,
                normalization: normalization_started.elapsed(),
                highlight_processing: Duration::ZERO,
                demosaic: Duration::ZERO,
            });
        }
        SensorLayout::Mosaic(normalization) => normalization,
    };
    let mosaic = normalization.normalize_full(frame, cancellation)?;
    let normalized = normalization_started.elapsed();
    let (width, height) = (mosaic.width(), mosaic.height());

    let highlight_started = Instant::now();
    let highlighted =
        apply_highlight_cancellable(mosaic, sensor.highlight_execution(), cancellation)?;
    let highlight_processing = highlight_started.elapsed();
    let highlight_scratch_bytes = estimated_highlight_scratch_bytes(
        recipe.raw.highlights.method,
        highlighted.diagnostics,
        width,
        height,
    )?;

    let demosaic_started = Instant::now();
    let algorithm = sensor.demosaic().algorithm();
    // Asking for the model loads it.
    let neural = (algorithm == DemosaicAlgorithm::Neural)
        .then(|| pipeline.neural(recipe))
        .flatten();
    let demosaiced = demosaic_cancellable(
        neural.as_deref(),
        &highlighted.mosaic,
        sensor.demosaic_balance(),
        algorithm,
        measure_grain,
        cancellation,
    )?;
    Ok(SensorRgb {
        demosaiced,
        highlight_diagnostics: highlighted.diagnostics,
        normalized_bytes: normalization.normalized_mosaic_bytes()?,
        highlight_scratch_bytes,
        normalization: normalized,
        highlight_processing,
        demosaic: demosaic_started.elapsed(),
    })
}
