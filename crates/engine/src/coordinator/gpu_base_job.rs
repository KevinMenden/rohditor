//! The resident GPU source of a preview, reduced for the fit view or rendered at Source 1:1.

use rohditor_core::{
    CancellationToken, CpuPipeline, MemoryEstimate, OpticsProvenance, PreviewOptions,
    SpatialCompletionDescription,
};
use rohditor_edit::EditRecipe;
use rohditor_gpu::{GpuPreviewError, GpuPreviewFrame, GpuSpatialPreview};
use tracing::{info, info_span};

use super::super::scheduler::PreviewCompletion;
use super::preview_job::log_preview_diagnostics;
use super::{PreviewBackend, PreviewJob, PreviewResolution, WorkerEvent, WorkerPreviewDiagnostics};
use crate::preview_cache::{PreviewCache, PreviewCacheKeys};
use crate::wake::EventSink;

#[derive(Debug)]
pub enum PreparedGpuSource {
    Reduced(GpuSpatialPreview),
    /// The finished frame. Its camera planes stay with the worker, which alone renders from them:
    /// held next to the frame too, they would leave no memory to develop a changed photo.
    Full {
        description: SpatialCompletionDescription,
        /// GPU memory of the planes and copies that the worker keeps.
        resident_bytes: u64,
        frame: Box<GpuPreviewFrame>,
    },
}

impl PreparedGpuSource {
    pub(super) fn dimensions(&self) -> (usize, usize) {
        match self {
            Self::Reduced(source) => source.dimensions(),
            Self::Full { description, .. } => description.source_dimensions(),
        }
    }

    pub(super) fn description(&self) -> &SpatialCompletionDescription {
        match self {
            Self::Reduced(source) => source.description(),
            Self::Full { description, .. } => description,
        }
    }

    pub(super) fn optics_provenance(&self) -> Option<&OpticsProvenance> {
        match self {
            Self::Reduced(source) => source.optics_provenance(),
            Self::Full { description, .. } => description.optics().provenance(),
        }
    }
}

/// Whether the GPU may render this preview. CPU-only stages route it to the CPU by choice. That
/// is a per-request answer, not a GPU failure: the GPU stays enabled.
pub(super) fn gpu_may_render(recipe: &EditRecipe) -> bool {
    rohditor_core::cpu_only_stage_reason(recipe).is_none()
}

pub(super) fn process_gpu_base(
    job: PreviewJob,
    sink: &EventSink<WorkerEvent>,
    cancellation: &CancellationToken,
    pipeline: &CpuPipeline,
    preview_cache: &mut PreviewCache,
) -> PreviewCompletion {
    let options = if job.resolution == PreviewResolution::SourceScale {
        PreviewOptions {
            max_long_edge: job.frame.info.width.max(job.frame.info.height),
            ..job.options
        }
    } else {
        job.options
    };
    let span = info_span!(
        "desktop.gpu_base",
        document_id = job.ticket.document_id,
        revision = job.ticket.revision
    );
    let _guard = span.enter();
    let keys = PreviewCacheKeys::new_for_pipeline(
        job.photo_id,
        &job.frame,
        &job.recipe,
        options,
        pipeline,
    )
    .for_lane(job.ticket.lane);
    let mut cache_hits = preview_cache.prepare(&keys, &job.frame);
    sink.preview_progress(
        job.ticket,
        "Preparing resident camera source, optics, and exact GPU preview reduction",
    );
    let prepared = if job.resolution == PreviewResolution::SourceScale {
        preview_cache
            .prepare_gpu_full(
                pipeline,
                &job.frame,
                &job.recipe,
                options,
                &keys,
                cancellation,
            )
            .and_then(|(source, metrics)| {
                let frame = preview_cache.render_gpu_full(
                    pipeline,
                    &source,
                    &job.recipe,
                    job.options.render.output_policy,
                    cancellation,
                )?;
                Ok((
                    PreparedGpuSource::Full {
                        description: source.description().clone(),
                        resident_bytes: source.estimated_bytes(),
                        frame: Box::new(frame),
                    },
                    metrics,
                ))
            })
    } else {
        preview_cache
            .prepare_gpu_spatial(
                pipeline,
                &job.frame,
                &job.recipe,
                options,
                &keys,
                cancellation,
            )
            .map(|(source, metrics)| (PreparedGpuSource::Reduced(source), metrics))
    };
    let (spatial, metrics) = match prepared {
        Ok(result) => result,
        Err(GpuPreviewError::Cancelled) => {
            info!("GPU spatial preview cancelled after being superseded");
            return PreviewCompletion::Cancelled;
        }
        Err(error) => {
            sink.send(WorkerEvent::GpuSpatialFailed {
                ticket: job.ticket,
                message: error.to_string(),
                routing: error.is_routing(),
            });
            return PreviewCompletion::Failed;
        }
    };
    // A detail slider can start from the demosaiced image and then uploads nothing either.
    cache_hits.reconstructed = metrics.uploaded_bytes == 0 && metrics.capture.total.is_zero();
    let description = spatial.description();
    let (width, height) = spatial.dimensions();
    let mut timings = description.preparation_timings();
    timings.capture_sharpening = metrics.capture.total;
    timings.resampling = metrics.spatial;
    timings.retouch = metrics.retouch;
    timings.total += metrics.capture.total + metrics.spatial + metrics.retouch;
    if !metrics.sensor_gpu {
        timings.total += metrics.upload;
    }
    let upload_preparation = timings.total;
    let cache_resident_bytes = preview_cache.resident_bytes();
    let source_pixels = description.source_dimensions().0 * description.source_dimensions().1;
    // Only the host-side upload and capture buffers exist; the GPU frame has no CPU buffers.
    let memory = MemoryEstimate {
        decoded_raw_bytes: description.decoded_raw_bytes(),
        normalized_mosaic_bytes: description.normalized_mosaic_bytes(),
        highlight_scratch_bytes: description.highlight_scratch_bytes(),
        detail_scratch_bytes: metrics.capture.estimated_host_bytes,
        estimated_peak_bytes: description
            .decoded_raw_bytes()
            .saturating_add(if metrics.sensor_gpu {
                0
            } else {
                source_pixels.saturating_mul(12)
            })
            .saturating_add(cache_resident_bytes),
        ..MemoryEstimate::default()
    };
    let mut diagnostics = WorkerPreviewDiagnostics::new(
        PreviewBackend::GpuBase,
        job.resolution,
        options.render.demosaic,
        cache_hits,
    )
    .with_optics(spatial.optics_provenance());
    diagnostics.sensor_gpu = metrics.sensor_gpu;
    diagnostics.timings = timings;
    diagnostics.highlight_diagnostics = description.highlight_diagnostics();
    diagnostics.capture_cpu_recovery = preview_cache.capture_recovery().is_some();
    diagnostics.detail = description.detail();
    diagnostics.memory = memory;
    diagnostics.cache_resident_bytes = cache_resident_bytes;
    log_preview_diagnostics(job.ticket, width, height, diagnostics);
    sink.send(WorkerEvent::GpuUploadReady {
        ticket: job.ticket,
        source: Box::new(spatial),
        diagnostics,
        upload_preparation,
    });
    PreviewCompletion::Completed
}
