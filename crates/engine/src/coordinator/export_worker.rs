//! Serial export execution, independent of preview/source preparation requests.

use std::panic::{AssertUnwindSafe, catch_unwind};
use std::path::PathBuf;
use std::sync::{Arc, mpsc};
use std::thread;
use std::time::Instant;

use rohditor_core::{
    CpuPipeline, DescriptiveMetadata, ExportError, ExportImage, ExportReport, ExportSettings,
    ExportSource, GainMapExportImage, PluginSet, RenderOptions, export_gain_map_image,
    export_image_with_plugins,
};
use rohditor_edit::EditRecipe;
use rohditor_gpu::{
    ExportBackend, ExportRender, ExportRequest, FallbackExporter, GpuCapabilities, GpuExportResult,
};
use rohditor_neural::{Backend, UpscaleFactor, Upscaler};
use rohditor_raw::RawFrame;
use tracing::{info, info_span};

use super::{JobKind, WorkerEvent, display_file_name, panic_message};
use crate::export_metadata::{ExportCredits, descriptive_metadata};
use crate::export_processor::Processor;
use crate::gain_map_export::{gain_map_headroom, render_gain_map};
use crate::luts::LutLibrary;
use crate::models::{ActiveDemosaicModel, InstalledModel};
use crate::wake::EventSink;

/// How a single-photo export worker obtains an [`Upscaler`] when upscaling is enabled.
#[derive(Debug, Clone)]
pub enum UpscalerSource {
    /// Pre-loaded upscaler (used by tests or callers that already loaded a model).
    Loaded(Arc<Upscaler>),
    /// Package loaded lazily on the export thread so UI frames stay responsive. The complete
    /// model retains its plugin bundle until the load finishes.
    Package {
        model: InstalledModel,
        factor: UpscaleFactor,
        backend: Backend,
    },
}

#[derive(Debug)]
pub struct ExportJob {
    pub(super) document_id: u64,
    pub(super) export_id: u64,
    pub(super) recipe_revision: u64,
    pub(super) destination: PathBuf,
    pub(super) frame: Arc<RawFrame>,
    pub(super) recipe: EditRecipe,
    pub(super) settings: ExportSettings,
    pub(super) render_options: RenderOptions,
    pub(super) plugins: PluginSet,
    pub(super) prefer_gpu: bool,
    pub(super) upscaler: Option<UpscalerSource>,
    /// The photo or **Virtual copy**, whose sidecar holds what the export writes about the photo.
    pub(super) photo: rohditor_sidecar::PhotoId,
    pub(super) credits: ExportCredits,
}

pub(super) fn start(
    pipeline: CpuPipeline,
    demosaic_model: ActiveDemosaicModel,
    luts: LutLibrary,
    sink: EventSink<WorkerEvent>,
) -> Option<mpsc::SyncSender<Box<ExportJob>>> {
    // One active export and one queued immutable snapshot bound retained work.
    let (requests, receiver) = mpsc::sync_channel::<Box<ExportJob>>(1);
    let worker = thread::Builder::new()
        .name("rohditor-export-worker".to_owned())
        .spawn(move || {
            let mut exporter = FallbackExporter::default();
            while let Ok(job) = receiver.recv() {
                let pipeline = (pipeline.clone()).with_neural_model(demosaic_model.current());
                let reporter = ExportReporter::new(&sink, &job);
                let result = catch_unwind(AssertUnwindSafe(|| {
                    process_export(*job, &reporter, &pipeline, &luts, &mut exporter);
                }));
                if let Err(payload) = result {
                    exporter.reset();
                    reporter.failure(format!(
                        "Export failed: {}",
                        panic_message(payload.as_ref())
                    ));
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
        ExportReporter::new(sink, &job)
            .failure("Export worker is unavailable or its queue is full".to_owned());
    }
}

/// Reports the progress and failure of one export job, tagged with its document, export id
/// and recipe revision.
struct ExportReporter<'a> {
    sink: &'a EventSink<WorkerEvent>,
    document_id: u64,
    export_id: u64,
    recipe_revision: u64,
}

impl<'a> ExportReporter<'a> {
    fn new(sink: &'a EventSink<WorkerEvent>, job: &ExportJob) -> Self {
        Self {
            sink,
            document_id: job.document_id,
            export_id: job.export_id,
            recipe_revision: job.recipe_revision,
        }
    }

    fn progress(&self, message: &str) {
        self.sink.progress(
            self.document_id,
            JobKind::Export,
            Some(self.recipe_revision),
            Some(self.export_id),
            message,
        );
    }

    fn warning(&self, message: String) {
        self.sink.send(WorkerEvent::Warning {
            document_id: self.document_id,
            message,
        });
    }

    fn failure(&self, message: String) {
        self.sink.failure(
            self.document_id,
            JobKind::Export,
            Some(self.recipe_revision),
            Some(self.export_id),
            message,
        );
    }
}

/// A developed export, ready to encode: a normal image, or an HDR gain-map JPEG's two
/// renditions.
enum DevelopedExport {
    Standard(ExportImage),
    GainMap(GainMapExportImage),
}

impl DevelopedExport {
    /// Encode and commit the file `job` asks for.
    fn write(
        &self,
        job: &ExportJob,
        descriptive: Option<&DescriptiveMetadata>,
        plugins: &PluginSet,
    ) -> Result<ExportReport, ExportError> {
        let source = ExportSource {
            info: &job.frame.info,
            descriptive,
        };
        match self {
            Self::Standard(image) => export_image_with_plugins(
                &job.destination,
                image,
                source,
                &job.settings,
                plugins,
                &|| false,
            ),
            Self::GainMap(image) => {
                export_gain_map_image(&job.destination, image, source, &job.settings)
            }
        }
    }
}

/// Develop, encode and commit `job`, reporting every step through `reporter`.
fn process_export(
    job: ExportJob,
    reporter: &ExportReporter<'_>,
    pipeline: &CpuPipeline,
    luts: &LutLibrary,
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
    // One immutable request snapshot supplies every CPU/fallback render stage of this export.
    let pipeline = pipeline.clone().with_plugins(job.plugins.clone());
    if let Err(error) = pipeline.plugins().check_format(&job.settings.format) {
        return reporter.failure(error.to_string());
    }
    // Read before the slow part, so a sidecar that cannot be used fails at once.
    let descriptive = match descriptive_metadata(&job.photo, &job.credits, &job.settings) {
        Ok(descriptive) => descriptive,
        Err(error) => {
            return reporter.failure(format!("Could not load the title and keywords: {error}"));
        }
    };
    let (luts, lut_warning) = luts.load_for(&job.recipe);
    let pipeline = pipeline.with_luts(luts);
    let demosaic_warning = pipeline.demosaic_warning(&job.frame, &job.recipe, job.render_options);
    let developed = match gain_map_headroom(&job.settings) {
        Some(headroom_stops) => {
            develop_gain_map_export(&job, headroom_stops, reporter, &pipeline, exporter)
        }
        None => develop_export(&job, reporter, &pipeline, exporter),
    };
    let (image, processor) = match developed {
        Ok(developed) => developed,
        Err(message) => return reporter.failure(message),
    };
    reporter.progress("Encoding and committing output");
    match image.write(&job, descriptive.as_ref(), pipeline.plugins()) {
        Ok(report) => {
            // One message, because the photo shows only its last warning.
            let warnings: Vec<_> = [
                lut_warning.map(|warning| format!("Exported without its LUT. {warning}")),
                demosaic_warning
                    .map(|warning| format!("Exported with another demosaic. {warning}.")),
            ]
            .into_iter()
            .flatten()
            .collect();
            if !warnings.is_empty() {
                reporter.warning(warnings.join(" "));
            }
            commit_export(job, reporter.sink, report, processor, started);
        }
        Err(error) => reporter.failure(format!("Could not write {file_name}: {error}")),
    }
}

/// Render `job` at full resolution, upscaled when its settings ask for it.
fn develop_export(
    job: &ExportJob,
    reporter: &ExportReporter<'_>,
    pipeline: &CpuPipeline,
    exporter: &mut FallbackExporter,
) -> Result<(DevelopedExport, Processor), String> {
    let upscaler = resolve_upscaler(job, reporter)?;
    reporter.progress("Developing full-resolution export");
    let rendered = exporter
        .render_with_upscale(
            export_request(job, pipeline),
            upscaler.as_deref(),
            &|| false,
            |error| {
                tracing::warn!(%error, "GPU export failed; using CPU reference");
                reporter.progress(&format!("GPU unavailable; exporting on CPU: {error}"));
            },
            || {
                if let Some(factor) = job.settings.upscale {
                    reporter.progress(&format!("Upscaling export ({})", factor.label()));
                }
            },
        )
        .map_err(|error| format!("Full-resolution CPU development failed: {error}"))?;
    let processor = Processor::from(&rendered);
    if let ExportRender::Gpu {
        result,
        capabilities,
    } = &rendered
    {
        log_gpu_export(result, capabilities);
    }
    Ok((DevelopedExport::Standard(rendered.into_image()), processor))
}

/// Render `job` as an HDR gain-map JPEG, `headroom_stops` above diffuse white, with no
/// upscaling (see `gain_map_export`).
fn develop_gain_map_export(
    job: &ExportJob,
    headroom_stops: u8,
    reporter: &ExportReporter<'_>,
    pipeline: &CpuPipeline,
    exporter: &mut FallbackExporter,
) -> Result<(DevelopedExport, Processor), String> {
    reporter.progress("Developing full-resolution HDR export");
    let (image, processor) = render_gain_map(
        exporter,
        export_request(job, pipeline),
        headroom_stops,
        |error| {
            tracing::warn!(%error, "GPU HDR export failed; using CPU reference");
            reporter.progress(&format!("GPU unavailable; exporting on CPU: {error}"));
        },
    )
    .map_err(|error| format!("Full-resolution CPU development failed: {error}"))?;
    Ok((DevelopedExport::GainMap(image), processor))
}

fn log_gpu_export(result: &GpuExportResult, capabilities: &GpuCapabilities) {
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

/// Report the written file of `job`.
fn commit_export(
    job: ExportJob,
    sink: &EventSink<WorkerEvent>,
    report: ExportReport,
    processor: Processor,
    started: Instant,
) {
    let elapsed = started.elapsed();
    info!(
        elapsed_ms = elapsed.as_millis(),
        bytes = report.bytes_written,
        hdr_headroom_stops = ?gain_map_headroom(&job.settings),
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

/// The render of `job`: on the GPU-with-CPU-fallback route, unless the job asks for the CPU.
fn export_request<'a>(job: &'a ExportJob, pipeline: &'a CpuPipeline) -> ExportRequest<'a> {
    ExportRequest {
        backend: if job.prefer_gpu {
            ExportBackend::PreferGpu
        } else {
            ExportBackend::Cpu
        },
        pipeline,
        frame: &job.frame,
        recipe: &job.recipe,
        options: job.render_options,
        settings: &job.settings,
    }
}

/// The upscaler `job` asks for: the loaded one, or its package loaded now.
fn resolve_upscaler(
    job: &ExportJob,
    reporter: &ExportReporter<'_>,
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
                model,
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
            reporter.progress(&format!("Loading {} upscale model", factor.label()));
            Upscaler::load_package(&model.path, *factor, *backend)
                .map(Arc::new)
                .map(Some)
                .map_err(|error| {
                    format!("Could not load {} upscale model: {error}", factor.label())
                })
        }
    }
}
