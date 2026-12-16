//! Serial export execution, independent of preview/source preparation requests.
use super::*;
use crate::gain_map_export::{gain_map_headroom, render_gain_map};
use rohditor_gpu::{ExportBackend, ExportRender, FallbackExporter};

pub(super) fn start(
    pipeline: CpuPipeline,
    sink: EventSink<WorkerEvent>,
) -> Option<mpsc::SyncSender<Box<ExportJob>>> {
    // One active export and one queued immutable snapshot bound retained work.
    let (requests, receiver) = mpsc::sync_channel::<Box<ExportJob>>(1);
    let worker = thread::Builder::new()
        .name("rohditor-export-worker".to_owned())
        .spawn(move || {
            let mut exporter = FallbackExporter::default();
            while let Ok(job) = receiver.recv() {
                let identity = (job.document_id, job.export_id, job.recipe_revision);
                let result = catch_unwind(AssertUnwindSafe(|| {
                    process_export(*job, &sink, &pipeline, &mut exporter);
                }));
                if let Err(payload) = result {
                    exporter.reset();
                    sink.failure(
                        identity.0,
                        JobKind::Export,
                        Some(identity.2),
                        Some(identity.1),
                        format!("Export failed: {}", panic_message(payload.as_ref())),
                    );
                }
            }
        });
    match worker {
        Ok(_) => Some(requests),
        Err(error) => {
            tracing::warn!(%error, "could not start export worker");
            None
        }
    }
}

/// Hand `job` to the export worker, or report at once that it is unavailable
/// or already has an export queued.
pub(super) fn submit(
    worker: &Option<mpsc::SyncSender<Box<ExportJob>>>,
    job: Box<ExportJob>,
    sink: &EventSink<WorkerEvent>,
) {
    let rejected = match worker {
        Some(worker) => worker.try_send(job).err().map(|error| match error {
            mpsc::TrySendError::Full(job) | mpsc::TrySendError::Disconnected(job) => job,
        }),
        None => Some(job),
    };
    if let Some(job) = rejected {
        sink.failure(
            job.document_id,
            JobKind::Export,
            Some(job.recipe_revision),
            Some(job.export_id),
            "Export worker is unavailable or its queue is full".to_owned(),
        );
    }
}

fn process_export(
    job: ExportJob,
    sink: &EventSink<WorkerEvent>,
    pipeline: &CpuPipeline,
    exporter: &mut FallbackExporter,
) {
    let file_name = display_file_name(&job.destination);
    let span = info_span!(
        "desktop.export",
        document_id = job.document_id,
        export_id = job.export_id,
        revision = job.recipe_revision,
        file = %file_name
    );
    let _guard = span.enter();
    let started = Instant::now();
    if let Some(headroom_stops) = gain_map_headroom(&job.settings) {
        process_gain_map_export(
            job,
            headroom_stops,
            sink,
            pipeline,
            exporter,
            &file_name,
            started,
        );
        return;
    }
    let upscaler = match resolve_upscaler(&job, sink) {
        Ok(upscaler) => upscaler,
        Err(message) => {
            sink.failure(
                job.document_id,
                JobKind::Export,
                Some(job.recipe_revision),
                Some(job.export_id),
                message,
            );
            return;
        }
    };

    sink.progress(
        job.document_id,
        JobKind::Export,
        Some(job.recipe_revision),
        Some(job.export_id),
        "Developing full-resolution export",
    );
    let backend = export_backend(&job);
    let rendered = exporter.render_with_upscale(
        backend,
        pipeline,
        &job.frame,
        &job.recipe,
        job.render_options,
        job.settings.format.bit_depth(),
        job.settings.dithering,
        job.settings.size,
        job.settings.sharpening,
        job.settings.color_space,
        upscaler.as_deref(),
        &|| false,
        |error| {
            tracing::warn!(%error, "GPU export failed; using CPU reference");
            sink.progress(
                job.document_id,
                JobKind::Export,
                Some(job.recipe_revision),
                Some(job.export_id),
                &format!("GPU unavailable; exporting on CPU: {error}"),
            );
        },
        || {
            if let Some(factor) = job.settings.upscale {
                sink.progress(
                    job.document_id,
                    JobKind::Export,
                    Some(job.recipe_revision),
                    Some(job.export_id),
                    &format!("Upscaling export ({})", factor.label()),
                );
            }
        },
    );
    let (image, processor) = match rendered {
        Ok(rendered) => {
            let processor = Processor::from(&rendered);
            if let ExportRender::Gpu {
                result,
                capabilities,
            } = &rendered
            {
                info!(adapter = %capabilities.adapter_name, driver = %capabilities.driver_info, "GPU export device");
                info!(
                    sensor_backend = if result.sensor_gpu { "GPU" } else { "CPU" },
                    upload_ms = result.upload_time.as_millis(),
                    color_readback_ms = result.color_and_readback_time.as_millis(),
                    gpu_bytes = result.estimated_gpu_bytes,
                    combined_gpu_reserved_bytes = result.combined_gpu_reservations.current_bytes,
                    combined_gpu_peak_reserved_bytes = result.combined_gpu_reservations.peak_bytes,
                    bands = result.submissions,
                    "GPU export color processing complete"
                );
            }
            (rendered.into_image(), processor)
        }
        Err(error) => {
            sink.failure(
                job.document_id,
                JobKind::Export,
                Some(job.recipe_revision),
                Some(job.export_id),
                format!("Full-resolution CPU development failed: {error}"),
            );
            return;
        }
    };

    sink.progress(
        job.document_id,
        JobKind::Export,
        Some(job.recipe_revision),
        Some(job.export_id),
        "Encoding and committing output",
    );
    match export_image(&job.destination, &image, &job.frame.info, job.settings) {
        Ok(report) => {
            let elapsed = started.elapsed();
            info!(
                elapsed_ms = elapsed.as_millis(),
                bytes = report.bytes_written,
                processor = %processor,
                "export complete"
            );
            sink.send(WorkerEvent::ExportReady {
                document_id: job.document_id,
                export_id: job.export_id,
                recipe_revision: job.recipe_revision,
                destination: job.destination,
                report,
                processor,
                elapsed,
            });
        }
        Err(error) => sink.failure(
            job.document_id,
            JobKind::Export,
            Some(job.recipe_revision),
            Some(job.export_id),
            format!("Could not write {file_name}: {error}"),
        ),
    }
}

/// The GPU-with-CPU-fallback route, unless the job asks for the CPU.
fn export_backend(job: &ExportJob) -> ExportBackend {
    if job.prefer_gpu {
        ExportBackend::PreferGpu
    } else {
        ExportBackend::Cpu
    }
}

/// An HDR gain-map JPEG, with no upscaling (see `gain_map_export`).
fn process_gain_map_export(
    job: ExportJob,
    headroom_stops: u8,
    sink: &EventSink<WorkerEvent>,
    pipeline: &CpuPipeline,
    exporter: &mut FallbackExporter,
    file_name: &str,
    started: Instant,
) {
    let progress = |message: &str| {
        sink.progress(
            job.document_id,
            JobKind::Export,
            Some(job.recipe_revision),
            Some(job.export_id),
            message,
        );
    };
    let fail = |message: String| {
        sink.failure(
            job.document_id,
            JobKind::Export,
            Some(job.recipe_revision),
            Some(job.export_id),
            message,
        );
    };
    progress("Developing full-resolution HDR export");
    let (image, processor) = match render_gain_map(
        exporter,
        export_backend(&job),
        pipeline,
        &job.frame,
        &job.recipe,
        job.render_options,
        &job.settings,
        headroom_stops,
        |error| {
            tracing::warn!(%error, "GPU HDR export failed; using CPU reference");
            progress(&format!("GPU unavailable; exporting on CPU: {error}"));
        },
    ) {
        Ok(rendered) => rendered,
        Err(error) => return fail(format!("Full-resolution CPU development failed: {error}")),
    };
    progress("Encoding and committing output");
    match export_gain_map_image(&job.destination, &image, &job.frame.info, job.settings) {
        Ok(report) => {
            let elapsed = started.elapsed();
            info!(
                elapsed_ms = elapsed.as_millis(),
                bytes = report.bytes_written,
                headroom_stops,
                processor = %processor,
                "HDR export complete"
            );
            sink.send(WorkerEvent::ExportReady {
                document_id: job.document_id,
                export_id: job.export_id,
                recipe_revision: job.recipe_revision,
                destination: job.destination,
                report,
                processor,
                elapsed,
            });
        }
        Err(error) => fail(format!("Could not write {file_name}: {error}")),
    }
}

fn resolve_upscaler(
    job: &ExportJob,
    sink: &EventSink<WorkerEvent>,
) -> Result<Option<Arc<Upscaler>>, String> {
    match (job.settings.upscale, &job.upscaler) {
        (None, None) => Ok(None),
        (None, Some(_)) => Err("Upscaler model supplied when AI upscaling is disabled".to_owned()),
        (Some(factor), None) => Err(format!(
            "AI upscaling ({}) was requested without an installed upscale model",
            factor.label()
        )),
        (Some(requested), Some(UpscalerSource::Loaded(upscaler))) => {
            if upscaler.factor() != requested {
                return Err(format!(
                    "Loaded upscaler is {} but {} was requested",
                    upscaler.factor(),
                    requested
                ));
            }
            Ok(Some(Arc::clone(upscaler)))
        }
        (
            Some(requested),
            Some(UpscalerSource::Package {
                dir,
                factor,
                backend,
            }),
        ) => {
            if *factor != requested {
                return Err(format!(
                    "Selected upscaler factor ({}) does not match export setting ({})",
                    factor, requested
                ));
            }
            sink.progress(
                job.document_id,
                JobKind::Export,
                Some(job.recipe_revision),
                Some(job.export_id),
                &format!("Loading {} upscale model", factor.label()),
            );
            Upscaler::load_package(dir, *factor, *backend)
                .map(Arc::new)
                .map(Some)
                .map_err(|error| {
                    format!("Could not load {} upscale model: {error}", factor.label())
                })
        }
    }
}
