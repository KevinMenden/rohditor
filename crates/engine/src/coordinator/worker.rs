// Worker orchestration is re-exported through the coordinator facade.
use std::any::Any;
use std::collections::HashSet;
use std::fmt;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::path::{Path, PathBuf};
use std::sync::{Arc, mpsc};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use image::RgbImage;
use rohditor_core::{
    CancellationToken, CorrectionComponents, CpuPipeline, ExportReport, ExportSettings,
    GamutMappingDiagnostics, HighlightDiagnostics, Histogram, MemoryEstimate, OpticsProvenance,
    OpticsService, PipelineError, PreviewOptions, RenderOptions, StageTimings, export_image,
    optics_query_from_info,
};
use rohditor_demosaic::DemosaicAlgorithm;
use rohditor_edit::EditRecipe;
use rohditor_gpu::{GpuPreviewError, GpuPreviewFrame, GpuSpatialFullSource, GpuSpatialPreview};
use rohditor_image::{DisplayRgbImage, Orientation, OrientationMap};
use rohditor_raw::{RawDecoder, RawFileInfo, RawFrame, RawSession, RawlerDecoder};
use tracing::{info, info_span};

use crate::document::{PreviewLane, PreviewTicket};
use crate::export_processor::Processor;
use crate::open_document::LensProfiles;
use crate::preview_cache::{PreviewCache, PreviewCacheHits, PreviewCacheKeys};
use crate::wake::WakeFn;

#[cfg(test)]
use super::scheduler::should_replace_preview;
use super::scheduler::{PreviewCompletion, PreviewMailbox};

#[path = "camera_look_worker.rs"]
mod camera_look_worker;
#[path = "export_worker.rs"]
mod export_worker;
#[path = "local_detail.rs"]
mod local_detail;
#[path = "mask_proxy.rs"]
mod mask_proxy;
#[path = "mixer_sample.rs"]
mod mixer_sample;
#[path = "neural_worker.rs"]
mod neural_worker;
#[path = "noise_worker.rs"]
mod noise_worker;
#[path = "range_jobs.rs"]
mod range_jobs;
#[path = "tone_sample.rs"]
mod tone_sample;

pub use camera_look_worker::CameraLookJob;
pub use mask_proxy::{MASK_PROXY_LONG_EDGE, MaskProxyJob};
pub use mixer_sample::MixerSampleJob;
pub use neural_worker::NeuralResult;
pub use noise_worker::NoiseProfileJob;
pub use range_jobs::{ColorSampleJob, MaskOverlayJob};
pub use tone_sample::ToneSampleJob;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum JobKind {
    Open,
    Preview,
    /// The before preview of a before/after comparison.
    Comparison,
    Export,
}

impl JobKind {
    /// The kind of a preview job of `lane`.
    pub const fn preview(lane: PreviewLane) -> Self {
        match lane {
            PreviewLane::Edited => Self::Preview,
            PreviewLane::Comparison => Self::Comparison,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PreviewBackend {
    Cpu,
    GpuBase,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum PreviewResolution {
    #[default]
    Fit,
    SourceScale,
}

#[derive(Debug)]
pub enum PreparedGpuSource {
    Reduced(GpuSpatialPreview),
    Full {
        source: GpuSpatialFullSource,
        frame: Box<GpuPreviewFrame>,
    },
}

impl PreparedGpuSource {
    fn dimensions(&self) -> (usize, usize) {
        match self {
            Self::Reduced(source) => source.dimensions(),
            Self::Full { source, .. } => source.dimensions(),
        }
    }

    fn description(&self) -> &rohditor_core::SpatialCompletionDescription {
        match self {
            Self::Reduced(source) => source.description(),
            Self::Full { source, .. } => source.description(),
        }
    }

    fn optics_provenance(&self) -> Option<&OpticsProvenance> {
        match self {
            Self::Reduced(source) => source.optics_provenance(),
            Self::Full { source, .. } => source.optics_provenance(),
        }
    }
}

impl PreviewBackend {
    pub const fn label(self) -> &'static str {
        match self {
            Self::Cpu => "CPU",
            Self::GpuBase => "GPU base",
        }
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, serde::Serialize)]
pub struct PreviewQueueStats {
    pub requested: u64,
    pub coalesced: u64,
    pub cancellation_requests: u64,
    pub cancelled: u64,
    pub completed: u64,
    pub failed: u64,
    pub pending: bool,
    pub active: bool,
}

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

impl fmt::Display for JobKind {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(match self {
            Self::Open => "open",
            Self::Preview => "preview",
            Self::Comparison => "comparison preview",
            Self::Export => "export",
        })
    }
}

#[derive(Debug, Clone)]
/// Packed 8-bit display RGB; the frontend converts it to its toolkit's image type.
pub struct WorkerImage {
    pub width: usize,
    pub height: usize,
    pub pixels: Vec<u8>,
}

impl WorkerImage {
    fn from_display(image: DisplayRgbImage<u8>) -> Result<Self, String> {
        let width = image.width();
        let height = image.height();
        let packed_stride = width
            .checked_mul(3)
            .ok_or_else(|| "preview row size overflowed".to_owned())?;
        if image.row_stride() == packed_stride {
            return Self::from_rgb(width, height, image.into_data());
        }

        let capacity = packed_stride
            .checked_mul(height)
            .ok_or_else(|| "preview sample count overflowed".to_owned())?;
        let mut pixels = Vec::with_capacity(capacity);
        for row in image.data().chunks(image.row_stride()).take(height) {
            pixels.extend_from_slice(&row[..packed_stride]);
        }
        Self::from_rgb(width, height, pixels)
    }

    fn from_rgb(width: usize, height: usize, pixels: Vec<u8>) -> Result<Self, String> {
        let expected = width
            .checked_mul(height)
            .and_then(|count| count.checked_mul(3))
            .ok_or_else(|| "preview sample count overflowed".to_owned())?;
        if pixels.len() != expected {
            return Err(format!(
                "preview contains {} RGB bytes, expected {expected}",
                pixels.len()
            ));
        }
        Ok(Self {
            width,
            height,
            pixels,
        })
    }
}

#[derive(Debug)]
pub enum WorkerEvent {
    Progress {
        document_id: u64,
        job: JobKind,
        revision: Option<u64>,
        preview_ticket: Option<PreviewTicket>,
        export_id: Option<u64>,
        detail: String,
    },
    MetadataReady {
        document_id: u64,
        info: Box<RawFileInfo>,
    },
    LensProfilesReady {
        document_id: u64,
        profiles: LensProfiles,
    },
    PlaceholderReady {
        document_id: u64,
        image: WorkerImage,
    },
    RawReady {
        document_id: u64,
        frame: Arc<RawFrame>,
    },
    PreviewReady {
        ticket: PreviewTicket,
        resolution: PreviewResolution,
        image: WorkerImage,
        histogram: Box<Histogram>,
        diagnostics: WorkerPreviewDiagnostics,
    },
    GpuUploadReady {
        ticket: PreviewTicket,
        source: Box<PreparedGpuSource>,
        diagnostics: WorkerPreviewDiagnostics,
        upload_preparation: Duration,
    },
    GpuSpatialFailed {
        ticket: PreviewTicket,
        message: String,
    },
    WhiteBalanceSampleReady {
        ticket: PreviewTicket,
        sample: [f32; 3],
    },
    WhiteBalanceSampleFailed {
        ticket: PreviewTicket,
        message: String,
    },
    /// The colour mixer's channel under a click of its picker.
    ColorMixerSampled {
        ticket: PreviewTicket,
        channel: Result<usize, String>,
    },
    /// The tone under a press of the tone targeting tool, on the axis of the job's target.
    ToneSampled {
        ticket: PreviewTicket,
        input: Result<f32, String>,
    },
    /// The colour under a click of the colour-range picker.
    ColorRangeSampleReady {
        ticket: PreviewTicket,
        pick: crate::tools::ColorPick,
        sample: rohditor_edit::ColorSample,
    },
    ColorRangeSampleFailed {
        ticket: PreviewTicket,
        message: String,
    },
    /// The overlay of a mask layer measured on the developed image (layers with range
    /// components).
    MaskOverlayReady {
        ticket: PreviewTicket,
        layer: u32,
        overlay: Box<rohditor_core::MaskAlphaImage>,
    },
    MaskOverlayFailed {
        ticket: PreviewTicket,
        layer: u32,
        message: String,
    },
    /// The proxy image a mask is segmented from.
    MaskProxyReady {
        ticket: PreviewTicket,
        proxy: Arc<rohditor_core::MaskProxy>,
    },
    MaskProxyFailed {
        ticket: PreviewTicket,
        message: String,
    },
    /// The luma noise profile of a document's demosaiced frame. `Ok(None)`
    /// means the frame is too small to profile.
    NoiseProfileReady {
        document_id: u64,
        result: Result<Option<rohditor_core::NoiseProfile>, String>,
    },
    /// The fitted camera look for a document, or why it could not be fitted.
    CameraLookReady {
        document_id: u64,
        /// The camera profile the fit was made against, so a frontend can drop
        /// a result that the user has since invalidated.
        camera_profile: rohditor_edit::CameraProfileSelection,
        result: Result<Box<rohditor_core::CameraLook>, String>,
    },
    ExportReady {
        document_id: u64,
        export_id: u64,
        recipe_revision: u64,
        destination: PathBuf,
        report: ExportReport,
        /// What rendered the export, including why the GPU was skipped.
        processor: Processor,
        elapsed: Duration,
    },
    /// The background neural demosaic of a document finished; previews
    /// requested from now on use it instead of the stand-in.
    NeuralDemosaicReady {
        document_id: u64,
    },
    Warning {
        document_id: u64,
        message: String,
    },
    Failed {
        document_id: u64,
        job: JobKind,
        revision: Option<u64>,
        export_id: Option<u64>,
        message: String,
    },
    WorkerStopped {
        message: String,
    },
}

#[derive(Debug, Clone)]
pub struct PreviewJob {
    pub ticket: PreviewTicket,
    pub(super) frame: Arc<RawFrame>,
    pub(super) recipe: EditRecipe,
    pub(super) options: PreviewOptions,
    pub(super) backend: PreviewBackend,
    pub(super) resolution: PreviewResolution,
}

#[derive(Debug)]
pub struct ExportJob {
    document_id: u64,
    export_id: u64,
    recipe_revision: u64,
    destination: PathBuf,
    frame: Arc<RawFrame>,
    recipe: EditRecipe,
    settings: ExportSettings,
    render_options: RenderOptions,
    prefer_gpu: bool,
}

#[derive(Debug)]
pub struct WhiteBalanceSampleJob {
    ticket: PreviewTicket,
    frame: Arc<RawFrame>,
    recipe: EditRecipe,
    coordinate: (f64, f64),
    options: PreviewOptions,
}

#[derive(Debug)]
pub enum WorkerRequest {
    CaptureDevice {
        adapter: wgpu::Adapter,
        device: wgpu::Device,
        queue: wgpu::Queue,
        target_format: wgpu::TextureFormat,
    },
    Open {
        document_id: u64,
        path: PathBuf,
    },
    PreviewAvailable,
    SampleWhiteBalance(Box<WhiteBalanceSampleJob>),
    SampleColorMixer(Box<MixerSampleJob>),
    SampleTone(Box<ToneSampleJob>),
    SampleColorRange(Box<ColorSampleJob>),
    RenderMaskOverlay(Box<MaskOverlayJob>),
    RenderMaskProxy(Box<MaskProxyJob>),
    FitCameraLook(Box<CameraLookJob>),
    EstimateNoise(Box<NoiseProfileJob>),
    Export(Box<ExportJob>),
    /// Sent by the neural worker thread, not by frontends.
    NeuralFinished(Box<NeuralResult>),
    AbandonDocument(u64),
    /// Drop the cached levels of the document's comparison lane.
    ReleaseComparison(u64),
    Shutdown,
}

pub struct RenderCoordinator {
    requests: mpsc::Sender<WorkerRequest>,
    events: mpsc::Receiver<WorkerEvent>,
    previews: Arc<PreviewMailbox>,
    range_jobs: range_jobs::RangeJobControl,
    worker: Option<JoinHandle<()>>,
}

impl RenderCoordinator {
    pub fn configure_capture_device(
        &self,
        adapter: wgpu::Adapter,
        device: wgpu::Device,
        queue: wgpu::Queue,
        target_format: wgpu::TextureFormat,
    ) -> Result<(), String> {
        self.send(WorkerRequest::CaptureDevice {
            adapter,
            device,
            queue,
            target_format,
        })
    }
    pub fn new(wake: WakeFn) -> Result<Self, String> {
        Self::with_neural(wake, None)
    }

    /// Like [`Self::new`], with a loaded model for [`DemosaicAlgorithm::Neural`].
    /// Previews show the classic stand-in until the background neural pass
    /// finishes ([`WorkerEvent::NeuralDemosaicReady`]); exports use it directly.
    pub fn with_neural(
        wake: WakeFn,
        neural: Option<Arc<rohditor_neural::NeuralDemosaicer>>,
    ) -> Result<Self, String> {
        Self::new_with_decoder(wake, Arc::new(RawlerDecoder::default()), neural)
    }

    fn new_with_decoder(
        wake: WakeFn,
        decoder: Arc<dyn RawDecoder>,
        neural: Option<Arc<rohditor_neural::NeuralDemosaicer>>,
    ) -> Result<Self, String> {
        let (request_sender, request_receiver) = mpsc::channel();
        let worker_requests = request_sender.clone();
        let (event_sender, event_receiver) = mpsc::channel();
        let previews = Arc::new(PreviewMailbox::default());
        let worker_previews = Arc::clone(&previews);
        let stopped_sender = event_sender.clone();
        let stopped_wake = wake.clone();
        let worker = thread::Builder::new()
            .name("rohditor-cpu-worker".to_owned())
            .spawn(move || {
                let result = catch_unwind(AssertUnwindSafe(|| {
                    worker_loop(
                        request_receiver,
                        worker_requests,
                        event_sender,
                        wake,
                        decoder,
                        worker_previews,
                        neural,
                    );
                }));
                if let Err(payload) = result {
                    send_event(
                        &stopped_sender,
                        &stopped_wake,
                        WorkerEvent::WorkerStopped {
                            message: format!(
                                "The background CPU worker stopped unexpectedly: {}",
                                panic_message(payload.as_ref())
                            ),
                        },
                    );
                }
            })
            .map_err(|error| format!("could not start the CPU worker: {error}"))?;
        Ok(Self {
            requests: request_sender,
            events: event_receiver,
            previews,
            range_jobs: range_jobs::RangeJobControl::default(),
            worker: Some(worker),
        })
    }

    pub fn open(&self, document_id: u64, path: PathBuf) -> Result<(), String> {
        self.send(WorkerRequest::Open { document_id, path })
    }

    pub fn preview(
        &self,
        ticket: PreviewTicket,
        frame: Arc<RawFrame>,
        recipe: EditRecipe,
        options: PreviewOptions,
    ) -> Result<(), String> {
        self.previews.queue(
            PreviewJob {
                ticket,
                frame,
                recipe,
                options,
                backend: PreviewBackend::Cpu,
                resolution: PreviewResolution::Fit,
            },
            &self.requests,
        )
    }

    pub fn source_scale_preview(
        &self,
        ticket: PreviewTicket,
        frame: Arc<RawFrame>,
        recipe: EditRecipe,
        options: PreviewOptions,
        prefer_gpu: bool,
    ) -> Result<(), String> {
        let gpu = prefer_gpu && gpu_may_render(&recipe);
        self.previews.queue(
            PreviewJob {
                ticket,
                frame,
                recipe,
                options,
                backend: if gpu {
                    PreviewBackend::GpuBase
                } else {
                    PreviewBackend::Cpu
                },
                resolution: PreviewResolution::SourceScale,
            },
            &self.requests,
        )
    }

    pub fn prepare_gpu_base(
        &self,
        ticket: PreviewTicket,
        frame: Arc<RawFrame>,
        recipe: EditRecipe,
        options: PreviewOptions,
    ) -> Result<(), String> {
        self.previews.queue(
            PreviewJob {
                ticket,
                frame,
                recipe,
                options,
                backend: PreviewBackend::GpuBase,
                resolution: PreviewResolution::Fit,
            },
            &self.requests,
        )
    }

    pub fn sample_white_balance(
        &self,
        ticket: PreviewTicket,
        frame: Arc<RawFrame>,
        recipe: EditRecipe,
        coordinate: (f64, f64),
        options: PreviewOptions,
    ) -> Result<(), String> {
        self.send(WorkerRequest::SampleWhiteBalance(Box::new(
            WhiteBalanceSampleJob {
                ticket,
                frame,
                recipe,
                coordinate,
                options,
            },
        )))
    }

    /// Find the colour mixer's channel under `position` (`0..1` over the image as shown). The
    /// result arrives as [`WorkerEvent::ColorMixerSampled`].
    pub fn sample_color_mixer(
        &self,
        ticket: PreviewTicket,
        frame: Arc<RawFrame>,
        recipe: EditRecipe,
        position: (f64, f64),
        options: PreviewOptions,
    ) -> Result<(), String> {
        self.send(WorkerRequest::SampleColorMixer(Box::new(MixerSampleJob {
            ticket,
            frame,
            recipe,
            position,
            options,
        })))
    }

    /// Find the tone under `position` (`0..1` over the image as shown) on the input axis of
    /// `target`. The result arrives as [`WorkerEvent::ToneSampled`].
    pub fn sample_tone(
        &self,
        ticket: PreviewTicket,
        frame: Arc<RawFrame>,
        recipe: EditRecipe,
        position: (f64, f64),
        target: crate::tools::ToneTarget,
        options: PreviewOptions,
    ) -> Result<(), String> {
        self.send(WorkerRequest::SampleTone(Box::new(ToneSampleJob {
            ticket,
            frame,
            recipe,
            position,
            target,
            options,
        })))
    }

    /// Sample the colour under `position` (`0..1` over the image as shown) for a colour range.
    /// The result arrives as [`WorkerEvent::ColorRangeSampleReady`] with `pick` echoed back.
    pub fn sample_color_range(
        &self,
        ticket: PreviewTicket,
        frame: Arc<RawFrame>,
        recipe: EditRecipe,
        position: (f64, f64),
        pick: crate::tools::ColorPick,
        options: PreviewOptions,
    ) -> Result<(), String> {
        self.send(WorkerRequest::SampleColorRange(Box::new(ColorSampleJob {
            ticket,
            frame,
            recipe,
            position,
            pick,
            options,
            liveness: self.range_jobs.sample(ticket.document_id),
        })))
    }

    /// Render the overlay of mask layer `layer` on the developed image, which layers with
    /// luminance or colour ranges need. The result arrives as
    /// [`WorkerEvent::MaskOverlayReady`].
    pub fn render_mask_overlay(
        &self,
        ticket: PreviewTicket,
        frame: Arc<RawFrame>,
        recipe: EditRecipe,
        layer: u32,
        options: PreviewOptions,
    ) -> Result<(), String> {
        self.send(WorkerRequest::RenderMaskOverlay(Box::new(MaskOverlayJob {
            ticket,
            frame,
            recipe,
            layer,
            options,
            liveness: self.range_jobs.overlay(ticket.document_id),
        })))
    }

    /// Render the proxy a segmentation model is run on, from the document's developed image.
    /// The result arrives as [`WorkerEvent::MaskProxyReady`]. Later edits do not make it stale,
    /// only closing the document does.
    pub fn render_mask_proxy(
        &self,
        ticket: PreviewTicket,
        frame: Arc<RawFrame>,
        recipe: EditRecipe,
        options: PreviewOptions,
    ) -> Result<(), String> {
        self.send(WorkerRequest::RenderMaskProxy(Box::new(MaskProxyJob {
            ticket,
            frame,
            recipe,
            options,
            liveness: self.range_jobs.proxy(ticket.document_id),
        })))
    }

    /// Fit the photo's camera look (tone and colour) to its embedded JPEG in
    /// the background. The result arrives as [`WorkerEvent::CameraLookReady`].
    pub fn fit_camera_look(
        &self,
        document_id: u64,
        path: PathBuf,
        frame: Arc<RawFrame>,
        camera_profile: rohditor_edit::CameraProfileSelection,
    ) -> Result<(), String> {
        self.send(WorkerRequest::FitCameraLook(Box::new(CameraLookJob {
            document_id,
            path,
            frame,
            camera_profile,
        })))
    }

    /// Profile the photo's noise in the background. The result arrives as
    /// [`WorkerEvent::NoiseProfileReady`].
    pub fn estimate_noise(
        &self,
        document_id: u64,
        frame: Arc<RawFrame>,
        render_options: RenderOptions,
    ) -> Result<(), String> {
        self.send(WorkerRequest::EstimateNoise(Box::new(NoiseProfileJob {
            document_id,
            frame,
            render_options,
        })))
    }

    #[allow(clippy::too_many_arguments)]
    pub fn export(
        &self,
        document_id: u64,
        export_id: u64,
        recipe_revision: u64,
        destination: PathBuf,
        frame: Arc<RawFrame>,
        recipe: EditRecipe,
        settings: ExportSettings,
        render_options: RenderOptions,
        prefer_gpu: bool,
    ) -> Result<(), String> {
        self.send(WorkerRequest::Export(Box::new(ExportJob {
            document_id,
            export_id,
            recipe_revision,
            destination,
            frame,
            recipe,
            settings,
            render_options,
            prefer_gpu,
        })))
    }

    pub fn abandon(&self, document_id: u64) {
        self.previews.abandon(document_id, None);
        self.range_jobs.cancel_document(document_id);
        drop(
            self.requests
                .send(WorkerRequest::AbandonDocument(document_id)),
        );
    }

    /// Drop the document's queued or running preview work in `lane`.
    pub fn cancel_preview(&self, document_id: u64, lane: PreviewLane) {
        self.previews.abandon(document_id, Some(lane));
    }

    /// End a comparison: drop its queued and running work and the levels the
    /// worker cached for it. The edit's own cache is untouched.
    pub fn end_comparison(&self, document_id: u64) {
        self.cancel_preview(document_id, PreviewLane::Comparison);
        drop(
            self.requests
                .send(WorkerRequest::ReleaseComparison(document_id)),
        );
    }

    pub fn try_events(&self) -> impl Iterator<Item = WorkerEvent> + '_ {
        self.events.try_iter()
    }

    pub fn preview_queue_stats(&self) -> PreviewQueueStats {
        self.previews.stats()
    }

    fn send(&self, request: WorkerRequest) -> Result<(), String> {
        self.requests
            .send(request)
            .map_err(|_| "the background CPU worker stopped unexpectedly".to_owned())
    }
}

impl Drop for RenderCoordinator {
    fn drop(&mut self) {
        // Do not join here: a close action must never wait for an in-flight RAW
        // render. Reap an already-finished thread, while an active worker exits
        // after its current operation observes shutdown or channel disconnect.
        self.previews.cancel_all();
        drop(self.requests.send(WorkerRequest::Shutdown));
        if self.worker.as_ref().is_some_and(JoinHandle::is_finished)
            && let Some(worker) = self.worker.take()
        {
            drop(worker.join());
        }
    }
}

fn worker_loop(
    receiver: mpsc::Receiver<WorkerRequest>,
    requests: mpsc::Sender<WorkerRequest>,
    sender: mpsc::Sender<WorkerEvent>,
    wake: WakeFn,
    decoder: Arc<dyn RawDecoder>,
    previews: Arc<PreviewMailbox>,
    neural_model: Option<Arc<rohditor_neural::NeuralDemosaicer>>,
) {
    let mut abandoned = HashSet::new();
    let mut preview_cache = PreviewCache::default();
    let pipeline = crate::pipeline::session_pipeline(neural_model);
    let requests_to_self = requests.clone();
    let mut neural = neural_worker::NeuralStage::start(&pipeline, requests);
    let noise_profiles = noise_worker::start(pipeline.clone(), sender.clone(), wake.clone());
    let exports = export_worker::start(pipeline.clone(), sender.clone(), wake.clone());
    let camera_looks = camera_look_worker::start(
        pipeline.clone(),
        decoder.clone(),
        sender.clone(),
        wake.clone(),
    );

    while let Ok(request) = receiver.recv() {
        if request_belongs_to_abandoned_document(&request, &abandoned) {
            continue;
        }

        match request {
            WorkerRequest::CaptureDevice {
                adapter,
                device,
                queue,
                target_format,
            } => preview_cache.configure_capture_device(adapter, device, queue, target_format),
            WorkerRequest::Open { document_id, path } => {
                abandoned.remove(&document_id);
                process_open(
                    document_id,
                    &path,
                    &sender,
                    &wake,
                    decoder.as_ref(),
                    pipeline.optics_service().map(AsRef::as_ref),
                );
            }
            WorkerRequest::PreviewAvailable => {
                let Some((mut scheduled, more)) = previews.take() else {
                    continue;
                };
                if more {
                    // Another lane's job waits behind this one. Queue its wake now,
                    // so requests sent meanwhile still run in order.
                    drop(requests_to_self.send(WorkerRequest::PreviewAvailable));
                }
                let ticket = scheduled.job.ticket;
                scheduled.job.options = neural.route(
                    ticket.document_id,
                    &scheduled.job.frame,
                    &scheduled.job.recipe,
                    scheduled.job.options,
                    &preview_cache,
                    !abandoned.contains(&ticket.document_id),
                );
                if scheduled.job.backend == PreviewBackend::Cpu {
                    preview_cache.select_cpu();
                }
                let completion = if abandoned.contains(&ticket.document_id) {
                    PreviewCompletion::Cancelled
                } else if scheduled.job.resolution == PreviewResolution::SourceScale {
                    match scheduled.job.backend {
                        PreviewBackend::Cpu => process_source_scale_preview(
                            scheduled.job,
                            &sender,
                            &wake,
                            &scheduled.cancellation,
                            &pipeline,
                            &mut preview_cache,
                        ),
                        PreviewBackend::GpuBase => process_gpu_base(
                            scheduled.job,
                            &sender,
                            &wake,
                            &scheduled.cancellation,
                            &pipeline,
                            &mut preview_cache,
                        ),
                    }
                } else {
                    match scheduled.job.backend {
                        PreviewBackend::Cpu => process_preview(
                            scheduled.job,
                            &sender,
                            &wake,
                            &scheduled.cancellation,
                            &pipeline,
                            &mut preview_cache,
                        ),
                        PreviewBackend::GpuBase => process_gpu_base(
                            scheduled.job,
                            &sender,
                            &wake,
                            &scheduled.cancellation,
                            &pipeline,
                            &mut preview_cache,
                        ),
                    }
                };
                if previews.finish(ticket, completion) {
                    // A preempted comparison waits to run again.
                    drop(requests_to_self.send(WorkerRequest::PreviewAvailable));
                }
            }
            WorkerRequest::SampleWhiteBalance(mut job) => {
                job.options = neural.route(
                    job.ticket.document_id,
                    &job.frame,
                    &job.recipe,
                    job.options,
                    &preview_cache,
                    false,
                );
                if !abandoned.contains(&job.ticket.document_id) {
                    process_white_balance_sample(
                        *job,
                        &sender,
                        &wake,
                        &pipeline,
                        &mut preview_cache,
                    );
                }
            }
            WorkerRequest::SampleColorMixer(mut job) => {
                job.options = neural.route(
                    job.ticket.document_id,
                    &job.frame,
                    &job.recipe,
                    job.options,
                    &preview_cache,
                    false,
                );
                if !abandoned.contains(&job.ticket.document_id) {
                    let event = WorkerEvent::ColorMixerSampled {
                        ticket: job.ticket,
                        channel: mixer_sample::mixer_channel(&job, &pipeline, &mut preview_cache),
                    };
                    send_event(&sender, &wake, event);
                }
            }
            WorkerRequest::SampleTone(mut job) => {
                job.options = neural.route(
                    job.ticket.document_id,
                    &job.frame,
                    &job.recipe,
                    job.options,
                    &preview_cache,
                    false,
                );
                if !abandoned.contains(&job.ticket.document_id) {
                    let event = WorkerEvent::ToneSampled {
                        ticket: job.ticket,
                        input: tone_sample::tone_input(&job, &pipeline, &mut preview_cache),
                    };
                    send_event(&sender, &wake, event);
                }
            }
            WorkerRequest::SampleColorRange(mut job) => {
                job.options = neural.route(
                    job.ticket.document_id,
                    &job.frame,
                    &job.recipe,
                    job.options,
                    &preview_cache,
                    false,
                );
                if !abandoned.contains(&job.ticket.document_id) {
                    range_jobs::process_color_sample(
                        *job,
                        &sender,
                        &wake,
                        &pipeline,
                        &mut preview_cache,
                    );
                }
            }
            WorkerRequest::RenderMaskOverlay(mut job) => {
                job.options = neural.route(
                    job.ticket.document_id,
                    &job.frame,
                    &job.recipe,
                    job.options,
                    &preview_cache,
                    false,
                );
                if !abandoned.contains(&job.ticket.document_id) {
                    range_jobs::process_mask_overlay(
                        *job,
                        &sender,
                        &wake,
                        &pipeline,
                        &mut preview_cache,
                    );
                }
            }
            WorkerRequest::RenderMaskProxy(mut job) => {
                job.options = neural.route(
                    job.ticket.document_id,
                    &job.frame,
                    &job.recipe,
                    job.options,
                    &preview_cache,
                    false,
                );
                if !abandoned.contains(&job.ticket.document_id) {
                    mask_proxy::process_mask_proxy(
                        *job,
                        &sender,
                        &wake,
                        &pipeline,
                        &mut preview_cache,
                    );
                }
            }
            WorkerRequest::FitCameraLook(job) => {
                let (document_id, camera_profile) = (job.document_id, job.camera_profile.clone());
                let submitted = camera_looks
                    .as_ref()
                    .is_some_and(|worker| worker.send(job).is_ok());
                if !submitted {
                    send_event(
                        &sender,
                        &wake,
                        WorkerEvent::CameraLookReady {
                            document_id,
                            camera_profile,
                            result: Err("The camera look worker is unavailable".to_owned()),
                        },
                    );
                }
            }
            WorkerRequest::EstimateNoise(job) => {
                let document_id = job.document_id;
                let submitted = noise_profiles
                    .as_ref()
                    .is_some_and(|worker| worker.send(job).is_ok());
                if !submitted {
                    send_event(
                        &sender,
                        &wake,
                        WorkerEvent::NoiseProfileReady {
                            document_id,
                            result: Err("The noise worker is unavailable".to_owned()),
                        },
                    );
                }
            }
            WorkerRequest::Export(job) => {
                if !abandoned.contains(&job.document_id)
                    && let Err(job) = export_worker::submit(&exports, job)
                {
                    send_failure(
                        &sender,
                        &wake,
                        job.document_id,
                        JobKind::Export,
                        Some(job.recipe_revision),
                        Some(job.export_id),
                        "Export worker is unavailable or its queue is full".to_owned(),
                    );
                }
            }
            WorkerRequest::NeuralFinished(result) => {
                neural.finish(*result, &mut preview_cache, &sender, &wake);
            }
            WorkerRequest::AbandonDocument(document_id) => {
                neural.abandon(document_id);
                abandoned.clear();
                abandoned.insert(document_id);
                preview_cache.clear_document(document_id);
            }
            WorkerRequest::ReleaseComparison(_) => {
                preview_cache.release_lane(PreviewLane::Comparison);
            }
            WorkerRequest::Shutdown => break,
        };
    }
}

fn request_belongs_to_abandoned_document(
    request: &WorkerRequest,
    abandoned: &HashSet<u64>,
) -> bool {
    request
        .document_id()
        .is_some_and(|document_id| abandoned.contains(&document_id))
}

impl WorkerRequest {
    const fn document_id(&self) -> Option<u64> {
        match self {
            Self::Open { document_id, .. }
            | Self::AbandonDocument(document_id)
            | Self::ReleaseComparison(document_id) => Some(*document_id),
            Self::Export(job) => Some(job.document_id),
            Self::FitCameraLook(job) => Some(job.document_id),
            Self::EstimateNoise(job) => Some(job.document_id),
            Self::SampleWhiteBalance(job) => Some(job.ticket.document_id),
            Self::SampleColorMixer(job) => Some(job.ticket.document_id),
            Self::SampleTone(job) => Some(job.ticket.document_id),
            Self::SampleColorRange(job) => Some(job.ticket.document_id),
            Self::RenderMaskOverlay(job) => Some(job.ticket.document_id),
            Self::RenderMaskProxy(job) => Some(job.ticket.document_id),
            Self::NeuralFinished(result) => Some(result.document_id()),
            Self::PreviewAvailable | Self::Shutdown | Self::CaptureDevice { .. } => None,
        }
    }
}

fn process_open(
    document_id: u64,
    path: &Path,
    sender: &mpsc::Sender<WorkerEvent>,
    wake: &WakeFn,
    decoder: &dyn RawDecoder,
    optics: Option<&OpticsService>,
) {
    let file_name = display_file_name(path);
    let span = info_span!("desktop.open", document_id, file = %file_name);
    let _guard = span.enter();
    send_progress(
        sender,
        wake,
        document_id,
        JobKind::Open,
        None,
        None,
        "Reading RAW metadata",
    );
    let mut session = match decoder.open(path) {
        Ok(session) => session,
        Err(error) => {
            send_failure(
                sender,
                wake,
                document_id,
                JobKind::Open,
                None,
                None,
                format!("Could not open {file_name}: {error}"),
            );
            return;
        }
    };
    let info = match session.probe() {
        Ok(info) => info,
        Err(error) => {
            send_failure(
                sender,
                wake,
                document_id,
                JobKind::Open,
                None,
                None,
                format!("Could not open {file_name}: {error}"),
            );
            return;
        }
    };
    send_event(
        sender,
        wake,
        WorkerEvent::MetadataReady {
            document_id,
            info: Box::new(info.clone()),
        },
    );
    let profiles = match optics {
        Some(optics) => {
            let query = optics_query_from_info(&info);
            LensProfiles {
                matched: Some(optics.profile_match(&query)),
                choices: optics.manual_candidates(&query),
                database: Some(optics.database_provenance().clone()),
                error: None,
            }
        }
        None => LensProfiles {
            error: Some("The bundled Lensfun database is unavailable".to_owned()),
            ..LensProfiles::default()
        },
    };
    send_event(
        sender,
        wake,
        WorkerEvent::LensProfilesReady {
            document_id,
            profiles,
        },
    );

    process_embedded_placeholder(
        document_id,
        info.orientation,
        session.as_mut(),
        sender,
        wake,
    );

    send_progress(
        sender,
        wake,
        document_id,
        JobKind::Open,
        None,
        None,
        "Decoding sensor data",
    );
    match session.decode() {
        Ok(frame) => {
            info!(
                width = frame.info.width,
                height = frame.info.height,
                "RAW decoded"
            );
            send_event(
                sender,
                wake,
                WorkerEvent::RawReady {
                    document_id,
                    frame: Arc::new(frame),
                },
            );
        }
        Err(error) => send_failure(
            sender,
            wake,
            document_id,
            JobKind::Open,
            None,
            None,
            format!("Could not decode {file_name}: {error}"),
        ),
    }
}

fn process_embedded_placeholder(
    document_id: u64,
    orientation: Orientation,
    session: &mut dyn RawSession,
    sender: &mpsc::Sender<WorkerEvent>,
    wake: &WakeFn,
) {
    send_progress(
        sender,
        wake,
        document_id,
        JobKind::Open,
        None,
        None,
        "Loading embedded preview",
    );
    match session.embedded_preview() {
        Ok(Some(preview)) => match decode_placeholder(&preview.bytes, orientation) {
            Ok(image) => send_event(
                sender,
                wake,
                WorkerEvent::PlaceholderReady { document_id, image },
            ),
            Err(error) => send_event(
                sender,
                wake,
                WorkerEvent::Warning {
                    document_id,
                    message: format!(
                        "The embedded preview could not be displayed ({error}); RAW development will continue."
                    ),
                },
            ),
        },
        Ok(None) => {}
        Err(error) => send_event(
            sender,
            wake,
            WorkerEvent::Warning {
                document_id,
                message: format!(
                    "The embedded preview could not be extracted ({error}); RAW development will continue."
                ),
            },
        ),
    }
}

fn process_preview(
    job: PreviewJob,
    sender: &mpsc::Sender<WorkerEvent>,
    wake: &WakeFn,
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
        job.ticket.document_id,
        &job.frame,
        &job.recipe,
        options,
        pipeline,
    )
    .for_lane(job.ticket.lane);
    let cache_hits = preview_cache.prepare(&keys, &job.frame);
    send_preview_progress(
        sender,
        wake,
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
    match develop_preview(
        &job,
        options,
        &keys,
        cache_hits,
        cancellation,
        pipeline,
        preview_cache,
    ) {
        Ok((display, histogram, diagnostics)) => match WorkerImage::from_display(display) {
            Ok(image) => {
                log_preview_diagnostics(job.ticket, image.width, image.height, diagnostics);
                send_event(
                    sender,
                    wake,
                    WorkerEvent::PreviewReady {
                        ticket: job.ticket,
                        resolution: job.resolution,
                        image,
                        histogram: Box::new(histogram),
                        diagnostics,
                    },
                );
                PreviewCompletion::Completed
            }
            Err(error) => {
                send_failure(
                    sender,
                    wake,
                    job.ticket.document_id,
                    JobKind::preview(job.ticket.lane),
                    Some(job.ticket.revision),
                    None,
                    format!("Could not prepare the CPU preview for display: {error}"),
                );
                PreviewCompletion::Failed
            }
        },
        Err(PipelineError::Cancelled) => {
            info!("CPU preview cancelled after being superseded");
            PreviewCompletion::Cancelled
        }
        Err(error) => {
            send_failure(
                sender,
                wake,
                job.ticket.document_id,
                JobKind::preview(job.ticket.lane),
                Some(job.ticket.revision),
                None,
                format!("CPU preview development failed: {error}"),
            );
            PreviewCompletion::Failed
        }
    }
}

fn process_source_scale_preview(
    job: PreviewJob,
    sender: &mpsc::Sender<WorkerEvent>,
    wake: &WakeFn,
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
    if job.backend != PreviewBackend::GpuBase {
        preview_cache.clear_document(job.ticket.document_id);
    }
    send_preview_progress(
        sender,
        wake,
        job.ticket,
        "Developing full-resolution 1:1 inspection",
    );
    let result =
        if job.backend == PreviewBackend::GpuBase && rohditor_core::detail_is_active(&job.recipe) {
            render_gpu_capture_source_scale(&job, pipeline, preview_cache, cancellation)
        } else {
            pipeline.render_source_scale_preview_cancellable(
                &job.frame,
                &job.recipe,
                options,
                cancellation,
            )
        };
    match result {
        Ok(result) => {
            let (optics_applied, optics_fallback, optics_scale) =
                optics_metrics(result.optics_provenance.as_ref());
            let diagnostics = WorkerPreviewDiagnostics {
                sensor_gpu: false,
                backend: PreviewBackend::Cpu,
                resolution: PreviewResolution::SourceScale,
                algorithm: options.demosaic,
                cache_hits: PreviewCacheHits {
                    decoded: true,
                    ..PreviewCacheHits::default()
                },
                timings: result.timings,
                highlight_diagnostics: result.highlight_diagnostics,
                capture_cpu_recovery: preview_cache.capture_recovery().is_some(),
                detail: result.detail,
                output_gamut_diagnostics: Some(result.output_gamut_diagnostics),
                memory: result.memory,
                cache_resident_bytes: preview_cache.resident_bytes(),
                workspace_reused: false,
                optics_applied,
                optics_used_infinity_distance_fallback: optics_fallback,
                optics_scale,
            };
            match WorkerImage::from_display(result.image) {
                Ok(image) => {
                    log_preview_diagnostics(job.ticket, image.width, image.height, diagnostics);
                    send_event(
                        sender,
                        wake,
                        WorkerEvent::PreviewReady {
                            ticket: job.ticket,
                            resolution: PreviewResolution::SourceScale,
                            image,
                            histogram: Box::new(result.histogram),
                            diagnostics,
                        },
                    );
                    PreviewCompletion::Completed
                }
                Err(error) => {
                    send_failure(
                        sender,
                        wake,
                        job.ticket.document_id,
                        JobKind::preview(job.ticket.lane),
                        Some(job.ticket.revision),
                        None,
                        format!("Could not prepare the 1:1 image for display: {error}"),
                    );
                    PreviewCompletion::Failed
                }
            }
        }
        Err(PipelineError::Cancelled) => {
            info!("source-scale preview cancelled after being superseded");
            PreviewCompletion::Cancelled
        }
        Err(error) => {
            send_failure(
                sender,
                wake,
                job.ticket.document_id,
                JobKind::preview(job.ticket.lane),
                Some(job.ticket.revision),
                None,
                format!("Source-scale preview development failed: {error}"),
            );
            PreviewCompletion::Failed
        }
    }
}

fn render_gpu_capture_source_scale(
    job: &PreviewJob,
    pipeline: &CpuPipeline,
    preview_cache: &mut PreviewCache,
    cancellation: &CancellationToken,
) -> Result<rohditor_core::RenderResult, PipelineError> {
    let options = PreviewOptions {
        max_long_edge: job.frame.info.width.max(job.frame.info.height),
        ..job.options
    };
    let keys = PreviewCacheKeys::new_for_pipeline(
        job.ticket.document_id,
        &job.frame,
        &job.recipe,
        options,
        pipeline,
    )
    .for_lane(job.ticket.lane);
    preview_cache.prepare(&keys, &job.frame);
    let reconstructed = preview_cache.prepare_spatial(
        pipeline,
        &job.frame,
        &job.recipe,
        options,
        &keys,
        true,
        cancellation,
    )?;
    let preparation = reconstructed.timings();
    let base = pipeline.prepare_preview_base_from_reconstruction_cancellable(
        &reconstructed,
        &job.recipe,
        cancellation,
    )?;
    drop(reconstructed);
    let mut result = pipeline.render_preview_from_base_reusing_cancellable(
        &base,
        &job.recipe,
        options.render.output_policy,
        &mut rohditor_core::CpuPreviewWorkspace::default(),
        cancellation,
    )?;
    result.timings.normalization = preparation.normalization;
    result.timings.highlight_processing = preparation.highlight_processing;
    result.timings.highlight_clipping = preparation.highlight_clipping;
    result.timings.demosaic = preparation.demosaic;
    result.timings.capture_sharpening = preparation.capture_sharpening;
    result.timings.optics = preparation.optics;
    result.timings.total += preparation.total;
    Ok(result)
}

fn process_gpu_base(
    job: PreviewJob,
    sender: &mpsc::Sender<WorkerEvent>,
    wake: &WakeFn,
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
        job.ticket.document_id,
        &job.frame,
        &job.recipe,
        options,
        pipeline,
    )
    .for_lane(job.ticket.lane);
    let mut cache_hits = preview_cache.prepare(&keys, &job.frame);
    send_preview_progress(
        sender,
        wake,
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
                    &source,
                    &job.recipe,
                    job.options.render.output_policy,
                    cancellation,
                )?;
                Ok((
                    PreparedGpuSource::Full {
                        source,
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
            send_event(
                sender,
                wake,
                WorkerEvent::GpuSpatialFailed {
                    ticket: job.ticket,
                    message: error.to_string(),
                },
            );
            return PreviewCompletion::Failed;
        }
    };
    cache_hits.reconstructed = metrics.uploaded_bytes == 0;
    let description = spatial.description();
    let (width, height) = spatial.dimensions();
    let mut timings = description.preparation_timings();
    timings.capture_sharpening = metrics.capture.total;
    timings.resampling = metrics.spatial;
    timings.total += metrics.capture.total + metrics.spatial;
    if !metrics.sensor_gpu {
        timings.total += metrics.upload;
    }
    let upload_preparation = timings.total;
    let (optics_applied, optics_fallback, optics_scale) =
        optics_metrics(spatial.optics_provenance());
    let cache_resident_bytes = preview_cache.resident_bytes();
    let source_pixels = description.source_dimensions().0 * description.source_dimensions().1;
    let memory = MemoryEstimate {
        decoded_raw_bytes: description.decoded_raw_bytes(),
        normalized_mosaic_bytes: description.normalized_mosaic_bytes(),
        highlight_scratch_bytes: description.highlight_scratch_bytes(),
        detail_scratch_bytes: metrics.capture.estimated_host_bytes,
        optics_output_bytes: 0,
        optics_scratch_bytes: 0,
        resample_intermediate_bytes: 0,
        linear_rgb_bytes: 0,
        export_resize_bytes: 0,
        display_rgb_bytes: 0,
        local_adjustment_bytes: 0,
        estimated_peak_bytes: description
            .decoded_raw_bytes()
            .saturating_add(if metrics.sensor_gpu {
                0
            } else {
                source_pixels.saturating_mul(12)
            })
            .saturating_add(cache_resident_bytes),
    };
    let diagnostics = WorkerPreviewDiagnostics {
        sensor_gpu: metrics.sensor_gpu,
        backend: PreviewBackend::GpuBase,
        resolution: job.resolution,
        algorithm: options.render.demosaic,
        cache_hits,
        timings,
        highlight_diagnostics: description.highlight_diagnostics(),
        capture_cpu_recovery: preview_cache.capture_recovery().is_some(),
        detail: description.detail(),
        output_gamut_diagnostics: None,
        memory,
        cache_resident_bytes,
        workspace_reused: false,
        optics_applied,
        optics_used_infinity_distance_fallback: optics_fallback,
        optics_scale,
    };
    log_preview_diagnostics(job.ticket, width, height, diagnostics);
    send_event(
        sender,
        wake,
        WorkerEvent::GpuUploadReady {
            ticket: job.ticket,
            source: Box::new(spatial),
            diagnostics,
            upload_preparation,
        },
    );
    PreviewCompletion::Completed
}

/// Whether the GPU may render this preview. CPU-only stages route it to the CPU by choice. That
/// is a per-request answer, not a GPU failure: the GPU stays enabled.
fn gpu_may_render(recipe: &EditRecipe) -> bool {
    rohditor_core::cpu_only_stage_reason(recipe).is_none()
}

/// A CPU fit preview: the display image, its histogram, and how it was made.
type DevelopedPreview = (DisplayRgbImage<u8>, Histogram, WorkerPreviewDiagnostics);

fn develop_preview(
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
        let memory = cached.memory;
        let highlight_diagnostics = preview_cache
            .demosaiced(keys)
            .map_or(HighlightDiagnostics::Off, |base| {
                base.highlight_diagnostics()
            });
        let (optics_applied, optics_fallback, optics_scale) = preview_cache
            .demosaiced(keys)
            .map(|base| optics_metrics(base.optics_provenance()))
            .unwrap_or((None, false, None));
        let timings = StageTimings {
            total: copy_started.elapsed(),
            ..StageTimings::default()
        };
        return Ok((
            image,
            histogram,
            WorkerPreviewDiagnostics {
                sensor_gpu: false,
                backend: PreviewBackend::Cpu,
                resolution: job.resolution,
                algorithm: options.render.demosaic,
                cache_hits,
                timings,
                highlight_diagnostics,
                capture_cpu_recovery: false,
                detail: preview_cache
                    .demosaiced(keys)
                    .and_then(|base| base.detail()),
                output_gamut_diagnostics: Some(cached.output_gamut_diagnostics),
                memory,
                cache_resident_bytes: preview_cache.resident_bytes(),
                workspace_reused: false,
                optics_applied,
                optics_used_infinity_distance_fallback: optics_fallback,
                optics_scale,
            },
        ));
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
    let Some((base, workspace)) = preview_cache.base_and_workspace(keys) else {
        return Err(cache_invariant(
            "demosaiced base was unavailable after preparation",
        ));
    };
    let mut result = pipeline.render_preview_from_base_reusing_cancellable(
        base,
        &job.recipe,
        options.render.output_policy,
        workspace,
        cancellation,
    )?;
    add_stage_timings(&mut result.timings, base_timings);
    let memory = result.memory;
    let timings = result.timings;
    let highlight_diagnostics = result.highlight_diagnostics;
    let (optics_applied, optics_fallback, optics_scale) =
        optics_metrics(result.optics_provenance.as_ref());
    preview_cache.insert_adjusted(
        keys,
        result.image.clone(),
        memory,
        result.output_gamut_diagnostics,
    );
    let diagnostics = WorkerPreviewDiagnostics {
        sensor_gpu: false,
        backend: PreviewBackend::Cpu,
        resolution: job.resolution,
        algorithm: options.render.demosaic,
        cache_hits,
        timings,
        highlight_diagnostics,
        capture_cpu_recovery: false,
        detail: result.detail,
        output_gamut_diagnostics: Some(result.output_gamut_diagnostics),
        memory,
        cache_resident_bytes: preview_cache.resident_bytes(),
        workspace_reused,
        optics_applied,
        optics_used_infinity_distance_fallback: optics_fallback,
        optics_scale,
    };
    Ok((result.image, result.histogram, diagnostics))
}

fn ensure_preview_base(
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
        let base = pipeline.prepare_preview_base_from_reconstruction_cancellable(
            reconstructed,
            &job.recipe,
            cancellation,
        )?;
        add_stage_timings(&mut timings, base.timings());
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

fn ensure_preview_reconstruction(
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
        add_stage_timings(&mut timings, reconstructed.timings());
        preview_cache.insert_reconstructed(keys, reconstructed);
    }
    cancellation.checkpoint()?;
    Ok(timings)
}

fn process_white_balance_sample(
    job: WhiteBalanceSampleJob,
    sender: &mpsc::Sender<WorkerEvent>,
    wake: &WakeFn,
    pipeline: &CpuPipeline,
    preview_cache: &mut PreviewCache,
) {
    let result = sample_white_balance_patch(&job, pipeline, preview_cache);
    let event = match result {
        Ok(sample) => WorkerEvent::WhiteBalanceSampleReady {
            ticket: job.ticket,
            sample,
        },
        Err(message) => WorkerEvent::WhiteBalanceSampleFailed {
            ticket: job.ticket,
            message,
        },
    };
    send_event(sender, wake, event);
}

fn sample_white_balance_patch(
    job: &WhiteBalanceSampleJob,
    pipeline: &CpuPipeline,
    preview_cache: &mut PreviewCache,
) -> Result<[f32; 3], String> {
    job.recipe
        .validate()
        .map_err(|error| format!("The current edit recipe is invalid: {error}"))?;

    let keys = PreviewCacheKeys::new_for_pipeline(
        job.ticket.document_id,
        &job.frame,
        &job.recipe,
        job.options,
        pipeline,
    );
    let cache_hits = preview_cache.prepare(&keys, &job.frame);
    let preview_job = PreviewJob {
        ticket: job.ticket,
        frame: Arc::clone(&job.frame),
        recipe: job.recipe.clone(),
        options: job.options,
        backend: PreviewBackend::Cpu,
        resolution: PreviewResolution::Fit,
    };
    let cancellation = CancellationToken::new();
    ensure_preview_reconstruction(
        &preview_job,
        job.options,
        &keys,
        cache_hits,
        &cancellation,
        pipeline,
        preview_cache,
    )
    .map_err(|error| format!("Could not prepare the white-balance sample: {error}"))?;
    let reconstructed = preview_cache.reconstructed(&keys).ok_or_else(|| {
        "The reconstructed preview was unavailable for white-balance sampling".to_owned()
    })?;

    sample_camera_native_patch(reconstructed, &job.recipe.geometry, job.coordinate)
}

/// The median camera colour around a position `0..1` over the image as shown. Lens
/// corrections are not followed.
fn sample_camera_native_patch(
    reconstructed: &rohditor_core::ReconstructedPreview,
    geometry: &rohditor_edit::GeometryAdjustments,
    coordinate: (f64, f64),
) -> Result<[f32; 3], String> {
    let image = reconstructed.image();
    let (columns, rows) = rohditor_core::developed_patch(
        (image.width(), image.height()),
        reconstructed.source_orientation(),
        geometry,
        coordinate,
    )
    .ok_or_else(|| "The white-balance sample is outside the photo".to_owned())?;
    let mut samples = [Vec::new(), Vec::new(), Vec::new()];

    for row in rows {
        for column in columns.clone() {
            let Some(pixel) = image.pixel(column, row) else {
                continue;
            };
            if pixel
                .iter()
                .all(|value| value.is_finite() && *value > 1.0e-5 && *value < 1.0)
            {
                for (channel, value) in samples.iter_mut().zip(pixel.iter().copied()) {
                    channel.push(value);
                }
            }
        }
    }

    if samples[0].len() < 5 {
        return Err(
            "Could not find enough unclipped, non-black pixels in that white-balance patch"
                .to_owned(),
        );
    }
    let mut median = [0.0; 3];
    for (channel, values) in samples.iter_mut().enumerate() {
        values.sort_by(f32::total_cmp);
        let middle = values.len() / 2;
        median[channel] = if values.len() % 2 == 0 {
            (values[middle - 1] + values[middle]) * 0.5
        } else {
            values[middle]
        };
        let spread = (values[values.len() - 1] - values[0]) / median[channel];
        if !median[channel].is_finite() || spread > 0.75 {
            return Err(
                "That white-balance patch is too varied; choose a larger neutral area".to_owned(),
            );
        }
    }
    Ok(median)
}

fn add_stage_timings(target: &mut StageTimings, additional: StageTimings) {
    target.metadata += additional.metadata;
    target.normalization += additional.normalization;
    target.highlight_processing += additional.highlight_processing;
    target.highlight_clipping += additional.highlight_clipping;
    target.demosaic += additional.demosaic;
    target.false_color += additional.false_color;
    target.chroma_noise_reduction += additional.chroma_noise_reduction;
    target.luminance_noise_reduction += additional.luminance_noise_reduction;
    target.capture_sharpening += additional.capture_sharpening;
    target.local_detail += additional.local_detail;
    target.optics += additional.optics;
    target.defringe += additional.defringe;
    target.resampling += additional.resampling;
    target.color_conversion += additional.color_conversion;
    target.adjustments += additional.adjustments;
    target.output_conversion += additional.output_conversion;
    target.total += additional.total;
}

fn optics_metrics(
    provenance: Option<&OpticsProvenance>,
) -> (Option<CorrectionComponents>, bool, Option<f32>) {
    provenance.map_or((None, false, None), |value| {
        (
            Some(value.applied),
            value.used_infinity_distance_fallback,
            Some(value.scale),
        )
    })
}

fn log_preview_diagnostics(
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
        adjustments_us = diagnostics.timings.adjustments.as_micros(),
        output_us = diagnostics.timings.output_conversion.as_micros(),
        total_us = diagnostics.timings.total.as_micros(),
        cache_bytes = diagnostics.cache_resident_bytes,
        estimated_peak_bytes = diagnostics.memory.estimated_peak_bytes,
        "preview processing complete"
    );
}

fn cache_invariant(reason: &str) -> PipelineError {
    PipelineError::InvalidMetadata {
        field: "preview_cache",
        reason: reason.to_owned(),
    }
}

fn decode_placeholder(bytes: &[u8], orientation: Orientation) -> Result<WorkerImage, String> {
    let decoded = image::load_from_memory(bytes)
        .map_err(|error| format!("JPEG decoding failed: {error}"))?
        .to_rgb8();
    let oriented = orient_rgb8(&decoded, orientation)?;
    WorkerImage::from_rgb(
        oriented.width() as usize,
        oriented.height() as usize,
        oriented.into_raw(),
    )
}

fn orient_rgb8(source: &RgbImage, orientation: Orientation) -> Result<RgbImage, String> {
    let (source_width, source_height) = source.dimensions();
    let source_width = usize::try_from(source_width)
        .map_err(|_| "embedded preview width exceeds this system's usize".to_owned())?;
    let source_height = usize::try_from(source_height)
        .map_err(|_| "embedded preview height exceeds this system's usize".to_owned())?;
    let orientation_map = OrientationMap::new(source_width, source_height, orientation)
        .map_err(|error| error.to_string())?;
    let (output_width, output_height) = orientation_map.output_dimensions();
    let samples = output_width
        .checked_mul(output_height)
        .and_then(|pixels| pixels.checked_mul(3))
        .ok_or_else(|| "embedded preview dimensions overflowed".to_owned())?;
    let mut output = vec![0_u8; samples];

    for output_y in 0..output_height {
        for output_x in 0..output_width {
            let (source_x, source_y) = orientation_map
                .source_coordinate(output_x, output_y)
                .ok_or_else(|| "embedded preview coordinate was out of range".to_owned())?;
            let source_x = u32::try_from(source_x)
                .map_err(|_| "embedded preview x coordinate exceeds u32".to_owned())?;
            let source_y = u32::try_from(source_y)
                .map_err(|_| "embedded preview y coordinate exceeds u32".to_owned())?;
            let source_pixel = source.get_pixel(source_x, source_y).0;
            let output_index = (output_y * output_width + output_x) * 3;
            output[output_index..output_index + 3].copy_from_slice(&source_pixel);
        }
    }
    let output_width =
        u32::try_from(output_width).map_err(|_| "oriented preview width exceeds u32".to_owned())?;
    let output_height = u32::try_from(output_height)
        .map_err(|_| "oriented preview height exceeds u32".to_owned())?;
    RgbImage::from_raw(output_width, output_height, output)
        .ok_or_else(|| "could not construct the oriented embedded preview".to_owned())
}

fn send_progress(
    sender: &mpsc::Sender<WorkerEvent>,
    wake: &WakeFn,
    document_id: u64,
    job: JobKind,
    revision: Option<u64>,
    export_id: Option<u64>,
    detail: &str,
) {
    send_event(
        sender,
        wake,
        WorkerEvent::Progress {
            document_id,
            job,
            revision,
            preview_ticket: None,
            export_id,
            detail: detail.to_owned(),
        },
    );
}

fn send_preview_progress(
    sender: &mpsc::Sender<WorkerEvent>,
    wake: &WakeFn,
    ticket: PreviewTicket,
    detail: &str,
) {
    send_event(
        sender,
        wake,
        WorkerEvent::Progress {
            document_id: ticket.document_id,
            job: JobKind::preview(ticket.lane),
            revision: Some(ticket.revision),
            preview_ticket: Some(ticket),
            export_id: None,
            detail: detail.to_owned(),
        },
    );
}

#[allow(clippy::too_many_arguments)]
fn send_failure(
    sender: &mpsc::Sender<WorkerEvent>,
    wake: &WakeFn,
    document_id: u64,
    job: JobKind,
    revision: Option<u64>,
    export_id: Option<u64>,
    message: String,
) {
    send_event(
        sender,
        wake,
        WorkerEvent::Failed {
            document_id,
            job,
            revision,
            export_id,
            message,
        },
    );
}

fn send_event(sender: &mpsc::Sender<WorkerEvent>, wake: &WakeFn, event: WorkerEvent) {
    if sender.send(event).is_ok() {
        wake();
    }
}

fn display_file_name(path: &Path) -> String {
    path.file_name()
        .and_then(|name| name.to_str())
        .unwrap_or("RAW file")
        .to_owned()
}

fn panic_message(payload: &(dyn Any + Send)) -> &str {
    payload
        .downcast_ref::<&str>()
        .copied()
        .or_else(|| payload.downcast_ref::<String>().map(String::as_str))
        .unwrap_or("unknown panic payload")
}

#[cfg(test)]
#[path = "worker_tests.rs"]
mod tests;

#[cfg(test)]
#[path = "comparison_tests.rs"]
mod comparison_tests;
