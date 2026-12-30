//! Previews that the CPU renders: the fit preview from the cached levels, and Source 1:1.

use std::sync::Arc;
use std::time::Instant;

use rohditor_core::{
    CancellationToken, CpuPipeline, HighlightDiagnostics, Histogram, PipelineError, PluginSet,
    PreviewOptions, RenderResult, StageTimings,
};
use rohditor_edit::EditRecipe;
use rohditor_image::DisplayRgbImage;
use rohditor_raw::RawFrame;
use tracing::{info, info_span};

use super::super::scheduler::PreviewCompletion;
use super::{JobKind, WorkerEvent, WorkerImage, WorkerPreviewDiagnostics, local_detail};
use crate::document::PreviewTicket;
use crate::preview_cache::{PreviewCache, PreviewCacheHits, PreviewCacheKeys};
use crate::wake::EventSink;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PreviewBackend {
    Cpu,
    GpuBase,
}

impl PreviewBackend {
    pub const fn label(self) -> &'static str {
        match self {
            Self::Cpu => "CPU",
            Self::GpuBase => "GPU base",
        }
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum PreviewResolution {
    #[default]
    Fit,
    SourceScale,
}

/// Which developed camera image a preview is rendered from, and so which cache it uses.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Development {
    /// The edit's: for the edit itself and for its **Before**, which shares it.
    Edit,
    /// The one that a comparison has for itself: for a **Candidate**, or for the edit with another
    /// demosaic method. The number tells the comparisons of a document apart: it is the revision
    /// that the comparison's requests start at.
    Compared(u64),
}

#[derive(Debug, Clone)]
pub struct PreviewJob {
    pub ticket: PreviewTicket,
    /// The photo the job develops: the ticket's document, or the candidate a comparison shows
    /// next to it.
    pub(in crate::coordinator) photo_id: u64,
    pub(in crate::coordinator) development: Development,
    pub(in crate::coordinator) frame: Arc<RawFrame>,
    pub(in crate::coordinator) recipe: EditRecipe,
    pub(in crate::coordinator) options: PreviewOptions,
    /// Immutable plugin snapshot used for both this job's adjusted key and its entire render.
    pub(in crate::coordinator) plugins: PluginSet,
    pub(in crate::coordinator) backend: PreviewBackend,
    pub(in crate::coordinator) resolution: PreviewResolution,
}

/// The progress of a comparison that waits for its background neural pass.
pub const DEVELOPING_NEURAL: &str = "Developing with Neural";

pub(super) fn process_preview(
    job: PreviewJob,
    sink: &EventSink<WorkerEvent>,
    cancellation: &CancellationToken,
    pipeline: &CpuPipeline,
    preview_cache: &mut PreviewCache,
) -> PreviewCompletion {
    let options = job.options;
    let span = info_span!(
        "desktop.preview",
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
    let cache_hits = preview_cache.prepare(&keys, &job.frame);
    sink.preview_progress(
        job.ticket,
        if cache_hits.adjusted {
            "Restoring cached adjusted CPU preview"
        } else if cache_hits.demosaiced {
            "Applying edits to cached demosaiced CPU base"
        } else if cache_hits.reconstructed {
            "Applying color to cached reconstructed CPU preview"
        } else {
            "Developing 2560 px CPU preview"
        },
    );
    let result = develop_preview(
        &job,
        options,
        &keys,
        cache_hits,
        cancellation,
        pipeline,
        preview_cache,
    );
    finish_cpu_preview(&job, sink, result)
}

pub(super) fn process_source_scale_preview(
    job: PreviewJob,
    sink: &EventSink<WorkerEvent>,
    cancellation: &CancellationToken,
    pipeline: &CpuPipeline,
    preview_cache: &mut PreviewCache,
) -> PreviewCompletion {
    let options = job.options.render;
    let span = info_span!(
        "desktop.source_scale_preview",
        document_id = job.ticket.document_id,
        revision = job.ticket.revision
    );
    let _guard = span.enter();
    sink.preview_progress(job.ticket, "Developing full-resolution 1:1 inspection");
    let result = render_source_scale(&job, pipeline, preview_cache, cancellation);
    let result = result.map(|result| {
        let mut diagnostics = WorkerPreviewDiagnostics::new(
            PreviewBackend::Cpu,
            PreviewResolution::SourceScale,
            options.demosaic,
            PreviewCacheHits {
                decoded: true,
                // A kept camera source reports no time for its stages. Not the demosaic, which
                // Linear raw never runs.
                reconstructed: result.timings.normalization.is_zero(),
                ..PreviewCacheHits::default()
            },
        )
        .with_render_result(&result);
        diagnostics.capture_cpu_recovery = preview_cache.capture_recovery().is_some();
        diagnostics.cache_resident_bytes = preview_cache.resident_bytes();
        (result.image, result.histogram, diagnostics)
    });
    finish_cpu_preview(&job, sink, result)
}

/// Report what became of a preview that the CPU rendered.
pub(super) fn finish_cpu_preview(
    job: &PreviewJob,
    sink: &EventSink<WorkerEvent>,
    result: Result<DevelopedPreview, PipelineError>,
) -> PreviewCompletion {
    let (image_name, development) = match job.resolution {
        PreviewResolution::Fit => ("CPU preview", "CPU preview"),
        PreviewResolution::SourceScale => ("1:1 image", "Source-scale preview"),
    };
    let failure = |message| {
        sink.failure(
            job.ticket.document_id,
            JobKind::preview(job.ticket.lane),
            Some(job.ticket.revision),
            None,
            message,
        );
        PreviewCompletion::Failed
    };
    match result {
        Ok((display, histogram, diagnostics)) => match WorkerImage::from_display(display) {
            Ok(image) => {
                log_preview_diagnostics(job.ticket, image.width, image.height, diagnostics);
                sink.send(WorkerEvent::PreviewReady {
                    ticket: job.ticket,
                    resolution: job.resolution,
                    image,
                    histogram: Box::new(histogram),
                    diagnostics,
                });
                PreviewCompletion::Completed
            }
            Err(error) => failure(format!(
                "Could not prepare the {image_name} for display: {error}"
            )),
        },
        Err(PipelineError::PluginFault { plugin_id, message }) => {
            sink.send(WorkerEvent::PluginFault {
                document_id: job.ticket.document_id,
                message: format!(
                    "Plugin {plugin_id} failed: {message}. Retrying without the faulted edit."
                ),
            });
            PreviewCompletion::Failed
        }
        Err(PipelineError::Cancelled) => {
            info!("{development} cancelled after being superseded");
            PreviewCompletion::Cancelled
        }
        Err(error) => failure(format!("{development} development failed: {error}")),
    }
}

/// Render the 1:1 image from the camera source that the cache keeps, so an edit after the detail
/// stage does not develop the RAW again. A photo that is too large for that, or has **Local
/// detail** (whose full-size copies need the room), is developed from the RAW without the cache.
fn render_source_scale(
    job: &PreviewJob,
    pipeline: &CpuPipeline,
    preview_cache: &mut PreviewCache,
    cancellation: &CancellationToken,
) -> Result<RenderResult, PipelineError> {
    let options = PreviewOptions {
        max_long_edge: job.frame.info.width.max(job.frame.info.height),
        ..job.options
    };
    if rohditor_core::local_detail_variants(&job.recipe).is_empty() {
        let keys = PreviewCacheKeys::new_for_pipeline(
            job.photo_id,
            &job.frame,
            &job.recipe,
            options,
            pipeline,
        );
        let reconstructed = preview_cache.prepare_source_scale(
            pipeline,
            &job.frame,
            &job.recipe,
            options,
            &keys,
            pipeline.source_scale_render_bytes(&job.frame, &job.recipe),
            cancellation,
        )?;
        if let Some(reconstructed) = reconstructed {
            return pipeline.render_source_scale_from_reconstruction(
                reconstructed,
                &job.recipe,
                options.render.output_policy,
                cancellation,
            );
        }
    }
    preview_cache.clear_document(job.photo_id);
    pipeline.render_source_scale_preview(&job.frame, &job.recipe, options.render, cancellation)
}

/// A CPU fit preview: the display image, its histogram, and how it was made.
pub(super) type DevelopedPreview = (DisplayRgbImage<u8>, Histogram, WorkerPreviewDiagnostics);

pub(super) fn develop_preview(
    job: &PreviewJob,
    options: PreviewOptions,
    keys: &PreviewCacheKeys,
    cache_hits: PreviewCacheHits,
    cancellation: &CancellationToken,
    pipeline: &CpuPipeline,
    preview_cache: &mut PreviewCache,
) -> Result<DevelopedPreview, PipelineError> {
    if let Some(cached) = preview_cache.adjusted(keys) {
        let copy_started = Instant::now();
        let image = cached.image.clone();
        let histogram = Histogram::from_display_rgb8(&image);
        let base = preview_cache.demosaiced(keys);
        let mut diagnostics = WorkerPreviewDiagnostics::new(
            PreviewBackend::Cpu,
            job.resolution,
            options.render.demosaic,
            cache_hits,
        )
        .with_optics(base.and_then(|base| base.optics_provenance()));
        diagnostics.timings = StageTimings {
            total: copy_started.elapsed(),
            ..StageTimings::default()
        };
        diagnostics.highlight_diagnostics = base.map_or(HighlightDiagnostics::Off, |base| {
            base.highlight_diagnostics()
        });
        diagnostics.detail = base.and_then(|base| base.detail());
        diagnostics.output_gamut_diagnostics = Some(cached.output_gamut_diagnostics);
        diagnostics.memory = cached.memory;
        diagnostics.cache_resident_bytes = preview_cache.resident_bytes();
        return Ok((image, histogram, diagnostics));
    }

    let base_timings = ensure_preview_base(
        job,
        options,
        keys,
        cache_hits,
        cancellation,
        pipeline,
        preview_cache,
    )?;
    let workspace_reused = preview_cache.workspace_reusable(keys);
    let mut plugin_stage = preview_cache.take_plugin_stage(keys);
    let Some((base, workspace)) = preview_cache.base_and_workspace(keys) else {
        return Err(cache_invariant(
            "demosaiced base was unavailable after preparation",
        ));
    };
    let rendered = pipeline.render_preview_with_plugin_cache(
        base,
        &job.recipe,
        options.render.output_policy,
        workspace,
        &mut plugin_stage,
        cancellation,
    );
    // A drag cancels renders all the time; the next one still starts from these frames.
    preview_cache.insert_plugin_stage(keys, plugin_stage);
    let mut result = rendered?;
    result.timings += base_timings;
    preview_cache.insert_adjusted(
        keys,
        result.image.clone(),
        result.memory,
        result.output_gamut_diagnostics,
    );
    let mut diagnostics = WorkerPreviewDiagnostics::new(
        PreviewBackend::Cpu,
        job.resolution,
        options.render.demosaic,
        cache_hits,
    )
    .with_render_result(&result);
    diagnostics.cache_resident_bytes = preview_cache.resident_bytes();
    diagnostics.workspace_reused = workspace_reused;
    Ok((result.image, result.histogram, diagnostics))
}

pub(super) fn ensure_preview_base(
    job: &PreviewJob,
    options: PreviewOptions,
    keys: &PreviewCacheKeys,
    cache_hits: PreviewCacheHits,
    cancellation: &CancellationToken,
    pipeline: &CpuPipeline,
    preview_cache: &mut PreviewCache,
) -> Result<StageTimings, PipelineError> {
    let mut timings = ensure_preview_reconstruction(
        job,
        options,
        keys,
        cache_hits,
        cancellation,
        pipeline,
        preview_cache,
    )?;
    if !cache_hits.demosaiced {
        let reconstructed = preview_cache.reconstructed(keys).ok_or_else(|| {
            cache_invariant("reconstructed preview was unavailable before color conversion")
        })?;
        let base = pipeline.prepare_preview_base_from_reconstruction(
            reconstructed,
            &job.recipe,
            cancellation,
        )?;
        timings += base.timings();
        let images = local_detail::prepare_images(
            job,
            options,
            cancellation,
            pipeline,
            preview_cache,
            &mut timings,
        )?;
        preview_cache.insert_demosaiced(keys, base.with_local_detail(images));
    }
    cancellation.checkpoint()?;
    Ok(timings)
}

pub(super) fn ensure_preview_reconstruction(
    job: &PreviewJob,
    options: PreviewOptions,
    keys: &PreviewCacheKeys,
    cache_hits: PreviewCacheHits,
    cancellation: &CancellationToken,
    pipeline: &CpuPipeline,
    preview_cache: &mut PreviewCache,
) -> Result<StageTimings, PipelineError> {
    let mut timings = StageTimings::default();
    if !cache_hits.reconstructed {
        let reconstructed = preview_cache.prepare_spatial(
            pipeline,
            &job.frame,
            &job.recipe,
            options,
            keys,
            job.backend == PreviewBackend::GpuBase,
            cancellation,
        )?;
        timings += reconstructed.timings();
        preview_cache.insert_reconstructed(keys, reconstructed);
    }
    cancellation.checkpoint()?;
    Ok(timings)
}

pub(super) fn log_preview_diagnostics(
    ticket: PreviewTicket,
    width: usize,
    height: usize,
    diagnostics: WorkerPreviewDiagnostics,
) {
    info!(
        document_id = ticket.document_id,
        revision = ticket.revision,
        backend = diagnostics.backend.label(),
        sensor_backend = if diagnostics.sensor_gpu { "GPU" } else { "CPU" },
        algorithm = ?diagnostics.algorithm,
        width,
        height,
        cache_decoded = diagnostics.cache_hits.decoded,
        cache_reconstructed = diagnostics.cache_hits.reconstructed,
        cache_demosaiced = diagnostics.cache_hits.demosaiced,
        cache_adjusted = diagnostics.cache_hits.adjusted,
        workspace_reused = diagnostics.workspace_reused,
        metadata_us = diagnostics.timings.metadata.as_micros(),
        normalization_us = diagnostics.timings.normalization.as_micros(),
        demosaic_us = diagnostics.timings.demosaic.as_micros(),
        false_color_us = diagnostics.timings.false_color.as_micros(),
        chroma_noise_reduction_us = diagnostics.timings.chroma_noise_reduction.as_micros(),
        luminance_noise_reduction_us = diagnostics.timings.luminance_noise_reduction.as_micros(),
        capture_sharpening_us = diagnostics.timings.capture_sharpening.as_micros(),
        local_detail_us = diagnostics.timings.local_detail.as_micros(),
        detail = ?diagnostics.detail,
        optics_us = diagnostics.timings.optics.as_micros(),
        defringe_us = diagnostics.timings.defringe.as_micros(),
        resampling_us = diagnostics.timings.resampling.as_micros(),
        color_us = diagnostics.timings.color_conversion.as_micros(),
        retouch_us = diagnostics.timings.retouch.as_micros(),
        adjustments_us = diagnostics.timings.adjustments.as_micros(),
        output_us = diagnostics.timings.output_conversion.as_micros(),
        total_us = diagnostics.timings.total.as_micros(),
        cache_bytes = diagnostics.cache_resident_bytes,
        estimated_peak_bytes = diagnostics.memory.estimated_peak_bytes,
        "preview processing complete"
    );
}

pub(super) fn cache_invariant(reason: &str) -> PipelineError {
    PipelineError::InvalidMetadata {
        field: "preview_cache",
        reason: reason.to_owned(),
    }
}
