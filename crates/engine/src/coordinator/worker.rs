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
    CancellationToken, CpuPipeline, ExportReport, ExportSettings, HighlightDiagnostics, Histogram,
    MemoryEstimate, OpticsProvenance, OpticsService, PipelineError, PluginSet, PreviewOptions,
    RenderOptions, SpatialCompletionDescription, StageTimings, embedded_lens_profile,
    optics_query_from_info,
};
use rohditor_demosaic::DemosaicAlgorithm;
use rohditor_edit::EditRecipe;
use rohditor_gpu::{GpuPreviewError, GpuPreviewFrame, GpuSpatialPreview};
use rohditor_image::{DisplayRgbImage, Orientation, OrientationMap};
use rohditor_neural::{Backend, UpscaleFactor, Upscaler};
use rohditor_raw::{RawDecoder, RawFileInfo, RawFrame, RawSession, RawlerDecoder};
use tracing::{info, info_span};

use crate::camera_look_cache::CameraLookCache;
use crate::document::{PreviewLane, PreviewTicket};
use crate::export_metadata::ExportCredits;
use crate::export_processor::Processor;
use crate::luts::LutLibrary;
use crate::models::InstalledModel;
use crate::noise_cache::NoiseCache;
use crate::open_document::LensProfiles;
use crate::preview_cache::{PreviewCache, PreviewCacheHits, PreviewCacheKeys};
use crate::wake::{EventSink, WakeFn};

#[cfg(test)]
use super::scheduler::should_replace_preview;
use super::scheduler::{PreviewCompletion, PreviewMailbox, ScheduledPreview};

#[path = "camera_look_worker.rs"]
mod camera_look_worker;
#[path = "command_job.rs"]
mod command_job;
#[path = "diagnostics.rs"]
mod diagnostics;
#[path = "export_worker.rs"]
mod export_worker;
#[path = "headroom_job.rs"]
mod headroom_job;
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
#[path = "retouch_source.rs"]
mod retouch_source;
#[path = "tone_sample.rs"]
mod tone_sample;

pub use camera_look_worker::CameraLookJob;
pub use command_job::CommandJob;
pub use diagnostics::WorkerPreviewDiagnostics;
pub use headroom_job::HeadroomOverlayJob;
pub use mask_proxy::{MASK_PROXY_LONG_EDGE, MaskProxyJob};
pub use mixer_sample::MixerSampleJob;
pub use neural_worker::NeuralResult;
pub use noise_worker::NoiseProfileJob;
pub use range_jobs::{ColorSampleJob, MaskOverlayJob};
pub use retouch_source::RetouchSourceJob;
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
    fn dimensions(&self) -> (usize, usize) {
        match self {
            Self::Reduced(source) => source.dimensions(),
            Self::Full { description, .. } => description.source_dimensions(),
        }
    }

    fn description(&self) -> &SpatialCompletionDescription {
        match self {
            Self::Reduced(source) => source.description(),
            Self::Full { description, .. } => description,
        }
    }

    fn optics_provenance(&self) -> Option<&OpticsProvenance> {
        match self {
            Self::Reduced(source) => source.optics_provenance(),
            Self::Full { description, .. } => description.optics().provenance(),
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
        /// The GPU works but cannot take this recipe ([`GpuPreviewError::is_routing`]).
        routing: bool,
    },
    WhiteBalanceSampleReady {
        ticket: PreviewTicket,
        sample: [f32; 3],
    },
    WhiteBalanceSampleFailed {
        ticket: PreviewTicket,
        message: String,
    },
    /// The color mixer's channel under a click of its picker.
    ColorMixerSampled {
        ticket: PreviewTicket,
        channel: Result<usize, String>,
    },
    /// The tone under a press of the tone targeting tool, on the axis of the job's target.
    ToneSampled {
        ticket: PreviewTicket,
        input: Result<f32, String>,
    },
    /// The color under a click of the color-range picker.
    ColorRangeSampleReady {
        ticket: PreviewTicket,
        pick: crate::tools::ColorPick,
        sample: rohditor_edit::ColorSample,
    },
    ColorRangeSampleFailed {
        ticket: PreviewTicket,
        message: String,
    },
    /// Where the new retouch spot `id` of the document takes its pixels from.
    RetouchSourceFound {
        document_id: u64,
        id: u64,
        source: Result<rohditor_edit::MaskPoint, String>,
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
    /// Preview-resolution HDR headroom overlay computed from the cached preview base.
    HeadroomOverlayReady {
        ticket: PreviewTicket,
        headroom_stops: u8,
        full_frame: bool,
        overlay: Box<rohditor_core::HeadroomMap>,
    },
    HeadroomOverlayFailed {
        ticket: PreviewTicket,
        headroom_stops: u8,
        full_frame: bool,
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
    /// What a plugin command answered: the settings to change, or why it could not.
    CommandFinished {
        document_id: u64,
        run: u64,
        result: Result<Vec<rohditor_plugin::SettingChange>, String>,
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
    /// A plugin faulted during this render. Its partial frame was discarded; the frontend should
    /// refresh the runtime snapshot and retry with the documented post-fault skip behavior.
    PluginFault {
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
    /// The photo the job develops: the ticket's document, or the candidate a comparison shows
    /// next to it.
    pub(super) photo_id: u64,
    pub(super) frame: Arc<RawFrame>,
    pub(super) recipe: EditRecipe,
    pub(super) options: PreviewOptions,
    /// Immutable plugin snapshot used for both this job's adjusted key and its entire render.
    pub(super) plugins: PluginSet,
    pub(super) backend: PreviewBackend,
    pub(super) resolution: PreviewResolution,
}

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
    document_id: u64,
    export_id: u64,
    recipe_revision: u64,
    destination: PathBuf,
    frame: Arc<RawFrame>,
    recipe: EditRecipe,
    settings: ExportSettings,
    render_options: RenderOptions,
    plugins: PluginSet,
    prefer_gpu: bool,
    upscaler: Option<UpscalerSource>,
    /// The photo or **Virtual copy**, whose sidecar holds what the export writes about the photo.
    photo: rohditor_sidecar::PhotoId,
    credits: ExportCredits,
}

/// A photo to open: its metadata, embedded preview and sensor data are read in turn.
#[derive(Debug)]
pub struct OpenJob {
    document_id: u64,
    path: PathBuf,
    /// Stale once the document is closed, also while this job still waits.
    liveness: range_jobs::Liveness,
}

#[derive(Debug)]
pub struct WhiteBalanceSampleJob {
    ticket: PreviewTicket,
    frame: Arc<RawFrame>,
    recipe: EditRecipe,
    /// Where the photo is sampled, `0..1` over the image as shown; `None` estimates the
    /// scene's neutral from the whole photo (auto white balance).
    coordinate: Option<(f64, f64)>,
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
    Open(OpenJob),
    PreviewAvailable,
    SampleWhiteBalance(Box<WhiteBalanceSampleJob>),
    SampleColorMixer(Box<MixerSampleJob>),
    SampleTone(Box<ToneSampleJob>),
    SampleColorRange(Box<ColorSampleJob>),
    FindRetouchSource(Box<RetouchSourceJob>),
    RenderMaskOverlay(Box<MaskOverlayJob>),
    RenderHeadroomOverlay(Box<HeadroomOverlayJob>),
    RenderMaskProxy(Box<MaskProxyJob>),
    RunCommand(Box<CommandJob>),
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
    headroom_jobs: headroom_job::HeadroomJobControl,
    worker: Option<JoinHandle<()>>,
    /// Where noise estimates are kept between runs; `None` estimates every open.
    noise_cache: Option<NoiseCache>,
    /// Where fitted camera looks are kept between runs; `None` fits every open.
    camera_look_cache: Option<CameraLookCache>,
    /// The installed LUTs, which previews and exports apply.
    luts: LutLibrary,
}

impl RenderCoordinator {
    /// Keep noise estimates in `cache` from now on, so a photo is profiled once.
    pub fn use_noise_cache(&mut self, cache: NoiseCache) {
        self.noise_cache = Some(cache);
    }

    /// The noise estimate cache in use, for work outside the coordinator (a batch export).
    #[must_use]
    pub fn noise_cache(&self) -> Option<&NoiseCache> {
        self.noise_cache.as_ref()
    }

    /// Keep fitted camera looks in `cache` from now on, so a photo is fitted once.
    pub fn use_camera_look_cache(&mut self, cache: CameraLookCache) {
        self.camera_look_cache = Some(cache);
    }

    /// The camera look cache in use, for work outside the coordinator (a batch export).
    #[must_use]
    pub fn camera_look_cache(&self) -> Option<&CameraLookCache> {
        self.camera_look_cache.as_ref()
    }

    /// The installed LUTs that previews and exports apply.
    #[must_use]
    pub const fn luts(&self) -> &LutLibrary {
        &self.luts
    }

    /// The stored noise estimate of the photo at `path`, read on the caller's thread (one small
    /// file): `None` when it has to be estimated, `Some(None)` when it is too small to profile.
    #[must_use]
    pub fn cached_noise_profile(
        &self,
        path: &Path,
        frame: &RawFrame,
        render_options: RenderOptions,
    ) -> Option<Option<rohditor_core::NoiseProfile>> {
        self.noise_cache
            .as_ref()?
            .entry(path, &frame.info, render_options)?
            .load()
    }

    /// The stored outcome of fitting the camera look of the photo at `path`, read on the
    /// caller's thread (one small file): `None` when it has to be fitted, an error when the photo
    /// cannot be.
    #[must_use]
    pub fn cached_camera_look(
        &self,
        path: &Path,
        frame: &RawFrame,
        camera_profile: &rohditor_edit::CameraProfileSelection,
    ) -> Option<Result<rohditor_core::CameraLook, String>> {
        self.camera_look_cache
            .as_ref()?
            .entry(path, &frame.info, camera_profile)?
            .load()
    }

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
        Self::with_neural(wake, None, LutLibrary::default())
    }

    /// Like [`Self::new`], with a loaded model for [`DemosaicAlgorithm::Neural`].
    /// Previews show the classic stand-in until the background neural pass
    /// finishes ([`WorkerEvent::NeuralDemosaicReady`]); exports use it directly.
    /// Previews and exports apply the LUTs of `luts`.
    pub fn with_neural(
        wake: WakeFn,
        neural: Option<Arc<rohditor_neural::NeuralDemosaicer>>,
        luts: LutLibrary,
    ) -> Result<Self, String> {
        Self::new_with_decoder(wake, Arc::new(RawlerDecoder::default()), neural, luts)
    }

    /// Start a worker with an already constructed optics/neural base pipeline. Interactive jobs
    /// attach their own immutable plugin snapshots, and the LUTs of `luts`, to clones of this pipeline.
    pub fn with_pipeline(
        wake: WakeFn,
        pipeline: CpuPipeline,
        luts: LutLibrary,
    ) -> Result<Self, String> {
        Self::new_with_decoder_and_pipeline(
            wake,
            Arc::new(RawlerDecoder::default()),
            pipeline,
            luts,
        )
    }

    pub(crate) fn new_with_decoder(
        wake: WakeFn,
        decoder: Arc<dyn RawDecoder>,
        neural: Option<Arc<rohditor_neural::NeuralDemosaicer>>,
        luts: LutLibrary,
    ) -> Result<Self, String> {
        Self::new_with_decoder_and_pipeline(
            wake,
            decoder,
            crate::pipeline::session_pipeline(neural),
            luts,
        )
    }

    fn new_with_decoder_and_pipeline(
        wake: WakeFn,
        decoder: Arc<dyn RawDecoder>,
        pipeline: CpuPipeline,
        luts: LutLibrary,
    ) -> Result<Self, String> {
        let (request_sender, request_receiver) = mpsc::channel();
        let worker_requests = request_sender.clone();
        let (event_sender, event_receiver) = mpsc::channel();
        let previews = Arc::new(PreviewMailbox::default());
        let worker_previews = Arc::clone(&previews);
        let sink = EventSink::new(event_sender, wake);
        let stopped_sink = sink.clone();
        let worker_luts = luts.clone();
        let worker = thread::Builder::new()
            .name("rohditor-cpu-worker".to_owned())
            .spawn(move || {
                let result = catch_unwind(AssertUnwindSafe(|| {
                    worker_loop(
                        request_receiver,
                        worker_requests,
                        sink,
                        decoder,
                        worker_previews,
                        pipeline,
                        worker_luts,
                    );
                }));
                if let Err(payload) = result {
                    stopped_sink.send(WorkerEvent::WorkerStopped {
                        message: format!(
                            "The background CPU worker stopped unexpectedly: {}",
                            panic_message(payload.as_ref())
                        ),
                    });
                }
            })
            .map_err(|error| format!("could not start the CPU worker: {error}"))?;
        Ok(Self {
            requests: request_sender,
            events: event_receiver,
            previews,
            range_jobs: range_jobs::RangeJobControl::default(),
            headroom_jobs: headroom_job::HeadroomJobControl::default(),
            worker: Some(worker),
            noise_cache: None,
            camera_look_cache: None,
            luts,
        })
    }

    pub fn open(&self, document_id: u64, path: PathBuf) -> Result<(), String> {
        let liveness = self.range_jobs.sample(document_id);
        self.send(WorkerRequest::Open(OpenJob {
            document_id,
            path,
            liveness,
        }))
    }

    pub fn preview(
        &self,
        ticket: PreviewTicket,
        frame: Arc<RawFrame>,
        recipe: EditRecipe,
        options: PreviewOptions,
    ) -> Result<(), String> {
        let photo_id = ticket.document_id;
        let resolution = PreviewResolution::Fit;
        self.cpu_preview(
            ticket,
            photo_id,
            frame,
            recipe,
            options,
            resolution,
            PluginSet::default(),
        )
    }

    /// Queue a fit preview with the exact plugin snapshot used for its cache key and render.
    pub fn preview_with_plugins(
        &self,
        ticket: PreviewTicket,
        frame: Arc<RawFrame>,
        recipe: EditRecipe,
        options: PreviewOptions,
        plugins: PluginSet,
    ) -> Result<(), String> {
        self.cpu_preview(
            ticket,
            ticket.document_id,
            frame,
            recipe,
            options,
            PreviewResolution::Fit,
            plugins,
        )
    }

    /// A preview in the comparison lane of the ticket's document, developing the photo
    /// `photo_id`: the document itself, or the candidate it is compared with.
    pub fn comparison_preview(
        &self,
        ticket: PreviewTicket,
        photo_id: u64,
        frame: Arc<RawFrame>,
        recipe: EditRecipe,
        options: PreviewOptions,
        resolution: PreviewResolution,
    ) -> Result<(), String> {
        self.comparison_preview_with_plugins(
            ticket,
            photo_id,
            frame,
            recipe,
            options,
            resolution,
            PluginSet::default(),
        )
    }

    /// Queue a comparison preview with its resolution and immutable plugin snapshot.
    #[allow(clippy::too_many_arguments)]
    pub fn comparison_preview_with_plugins(
        &self,
        ticket: PreviewTicket,
        photo_id: u64,
        frame: Arc<RawFrame>,
        recipe: EditRecipe,
        options: PreviewOptions,
        resolution: PreviewResolution,
        plugins: PluginSet,
    ) -> Result<(), String> {
        debug_assert_eq!(ticket.lane, PreviewLane::Comparison);
        self.cpu_preview(
            ticket, photo_id, frame, recipe, options, resolution, plugins,
        )
    }

    #[allow(clippy::too_many_arguments)]
    fn cpu_preview(
        &self,
        ticket: PreviewTicket,
        photo_id: u64,
        frame: Arc<RawFrame>,
        recipe: EditRecipe,
        options: PreviewOptions,
        resolution: PreviewResolution,
        plugins: PluginSet,
    ) -> Result<(), String> {
        self.previews.queue(
            PreviewJob {
                ticket,
                photo_id,
                frame,
                recipe,
                options,
                plugins,
                backend: PreviewBackend::Cpu,
                resolution,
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
        self.source_scale_preview_with_plugins(
            ticket,
            frame,
            recipe,
            options,
            prefer_gpu,
            PluginSet::default(),
        )
    }

    /// Queue a Source 1:1 preview with an immutable plugin snapshot.
    pub fn source_scale_preview_with_plugins(
        &self,
        ticket: PreviewTicket,
        frame: Arc<RawFrame>,
        recipe: EditRecipe,
        options: PreviewOptions,
        prefer_gpu: bool,
        plugins: PluginSet,
    ) -> Result<(), String> {
        let gpu = prefer_gpu && gpu_may_render(&recipe);
        self.previews.queue(
            PreviewJob {
                ticket,
                photo_id: ticket.document_id,
                frame,
                recipe,
                options,
                plugins,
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
        self.prepare_gpu_base_with_plugins(ticket, frame, recipe, options, PluginSet::default())
    }

    /// Prepare a resident GPU base while retaining the request's plugin snapshot for fallback.
    pub fn prepare_gpu_base_with_plugins(
        &self,
        ticket: PreviewTicket,
        frame: Arc<RawFrame>,
        recipe: EditRecipe,
        options: PreviewOptions,
        plugins: PluginSet,
    ) -> Result<(), String> {
        self.previews.queue(
            PreviewJob {
                ticket,
                photo_id: ticket.document_id,
                frame,
                recipe,
                options,
                plugins,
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
                coordinate: Some(coordinate),
                options,
            },
        )))
    }

    /// Estimate the neutral of the whole photo (auto white balance). The result arrives like
    /// that of [`Self::sample_white_balance`].
    pub fn estimate_white_balance(
        &self,
        ticket: PreviewTicket,
        frame: Arc<RawFrame>,
        recipe: EditRecipe,
        options: PreviewOptions,
    ) -> Result<(), String> {
        self.send(WorkerRequest::SampleWhiteBalance(Box::new(
            WhiteBalanceSampleJob {
                ticket,
                frame,
                recipe,
                coordinate: None,
                options,
            },
        )))
    }

    /// Find the color mixer's channel under `position` (`0..1` over the image as shown). The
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

    /// Sample the color under `position` (`0..1` over the image as shown) for a color range.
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

    /// Look for the source of a new retouch spot on the developed image. `recipe` does not have
    /// the spot yet. The result arrives as [`WorkerEvent::RetouchSourceFound`] with `id` echoed
    /// back.
    pub fn find_retouch_source(
        &self,
        ticket: PreviewTicket,
        frame: Arc<RawFrame>,
        recipe: EditRecipe,
        id: u64,
        spot: rohditor_edit::RetouchSpot,
        options: PreviewOptions,
    ) -> Result<(), String> {
        self.send(WorkerRequest::FindRetouchSource(Box::new(
            RetouchSourceJob {
                ticket,
                frame,
                recipe,
                id,
                spot,
                options,
                liveness: self.range_jobs.sample(ticket.document_id),
            },
        )))
    }

    /// Render the overlay of mask layer `layer` on the developed image, which layers with
    /// luminance or color ranges need. The result arrives as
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

    /// Render the preview-resolution HDR headroom overlay for `headroom_stops` above diffuse
    /// white, sharing the worker's cached demosaiced base. The result arrives as
    /// [`WorkerEvent::HeadroomOverlayReady`].
    pub fn render_headroom_overlay(
        &self,
        ticket: PreviewTicket,
        frame: Arc<RawFrame>,
        recipe: EditRecipe,
        headroom_stops: u8,
        full_frame: bool,
        options: PreviewOptions,
    ) -> Result<(), String> {
        self.render_headroom_overlay_with_plugins(
            ticket,
            frame,
            recipe,
            headroom_stops,
            full_frame,
            options,
            PluginSet::default(),
        )
    }

    /// Render a headroom overlay with the same plugin snapshot as its adjusted cache key.
    #[allow(clippy::too_many_arguments)]
    pub fn render_headroom_overlay_with_plugins(
        &self,
        ticket: PreviewTicket,
        frame: Arc<RawFrame>,
        recipe: EditRecipe,
        headroom_stops: u8,
        full_frame: bool,
        options: PreviewOptions,
        plugins: PluginSet,
    ) -> Result<(), String> {
        self.send(WorkerRequest::RenderHeadroomOverlay(Box::new(
            HeadroomOverlayJob {
                ticket,
                frame,
                recipe,
                headroom_stops,
                full_frame,
                options,
                plugins,
                liveness: self.headroom_jobs.request(ticket.document_id),
            },
        )))
    }

    /// Cancel any queued or running HDR headroom overlay render for `document_id` while leaving
    /// base preparation alive.
    pub fn cancel_headroom_overlay(&self, document_id: u64) {
        self.headroom_jobs.cancel_headroom(document_id);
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

    /// Run a plugin command on a photo. Its answer arrives as [`WorkerEvent::CommandFinished`],
    /// unless the job's token is cancelled first.
    pub fn run_command(&self, job: CommandJob) -> Result<(), String> {
        self.send(WorkerRequest::RunCommand(Box::new(job)))
    }

    /// Fit the photo's camera look (tone and color) to its embedded JPEG in
    /// the background, and store it in the camera look cache. The result arrives as [`WorkerEvent::CameraLookReady`], unless the
    /// document is abandoned first.
    pub fn fit_camera_look(
        &self,
        document_id: u64,
        path: PathBuf,
        frame: Arc<RawFrame>,
        camera_profile: rohditor_edit::CameraProfileSelection,
    ) -> Result<(), String> {
        let cache = (self.camera_look_cache.as_ref())
            .and_then(|cache| cache.entry(&path, &frame.info, &camera_profile));
        self.send(WorkerRequest::FitCameraLook(Box::new(CameraLookJob {
            document_id,
            path,
            frame,
            camera_profile,
            cache,
            liveness: self.range_jobs.sample(document_id),
        })))
    }

    /// Profile the noise of the photo at `path` in the background, and store the estimate in
    /// the noise cache. The result arrives as [`WorkerEvent::NoiseProfileReady`], unless the
    /// document is abandoned before its turn comes.
    pub fn estimate_noise(
        &self,
        document_id: u64,
        path: &Path,
        frame: Arc<RawFrame>,
        render_options: RenderOptions,
    ) -> Result<(), String> {
        let cache = (self.noise_cache.as_ref())
            .and_then(|cache| cache.entry(path, &frame.info, render_options));
        self.send(WorkerRequest::EstimateNoise(Box::new(NoiseProfileJob {
            document_id,
            frame,
            render_options,
            cache,
            liveness: self.range_jobs.sample(document_id),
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
        upscaler: Option<UpscalerSource>,
        photo: rohditor_sidecar::PhotoId,
        credits: ExportCredits,
        plugins: PluginSet,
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
            plugins,
            prefer_gpu,
            upscaler,
            photo,
            credits,
        })))
    }

    pub fn abandon(&self, document_id: u64) {
        self.previews.abandon(document_id, None);
        self.range_jobs.cancel_document(document_id);
        self.headroom_jobs.cancel_document(document_id);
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
    sink: EventSink<WorkerEvent>,
    decoder: Arc<dyn RawDecoder>,
    previews: Arc<PreviewMailbox>,
    pipeline: CpuPipeline,
    luts: LutLibrary,
) {
    // Every document the frontend has closed. Document ids are never reused,
    // so an id stays for the whole session (one `u64` per closed document).
    // Requests that still arrive for it, such as a neural result that finished
    // while the document closed, are dropped before the match below.
    let mut abandoned = HashSet::new();
    let mut preview_cache = PreviewCache::default();
    // A cache holds one decoded photo, so rendering a comparison's candidate through the
    // edit's cache would evict everything of the edit on every switch. It has no capture
    // device: the comparison renders on the CPU.
    let mut candidate_cache = PreviewCache::default();
    let requests_to_self = requests.clone();
    let mut neural = neural_worker::NeuralStage::start(&pipeline, requests);
    let noise_profiles = noise_worker::start(pipeline.clone(), sink.clone());
    let exports = export_worker::start(pipeline.clone(), luts.clone(), sink.clone());
    let camera_looks = camera_look_worker::start(pipeline.clone(), decoder.clone(), sink.clone());

    while let Ok(request) = receiver.recv() {
        if request_belongs_to_abandoned_document(&request, &abandoned) {
            continue;
        }

        // Sampling jobs use the neural camera source only when it is already
        // cached; unlike previews they never start the background pass.
        match request {
            WorkerRequest::CaptureDevice {
                adapter,
                device,
                queue,
                target_format,
            } => preview_cache.configure_capture_device(adapter, device, queue, target_format),
            WorkerRequest::Open(job) => process_open(
                &job,
                &sink,
                decoder.as_ref(),
                pipeline.optics_service().map(AsRef::as_ref),
            ),
            WorkerRequest::PreviewAvailable => {
                let Some((scheduled, more)) = previews.take() else {
                    continue;
                };
                if more {
                    // Another lane's job waits behind this one. Queue its wake now,
                    // so requests sent meanwhile still run in order.
                    drop(requests_to_self.send(WorkerRequest::PreviewAvailable));
                }
                let ticket = scheduled.job.ticket;
                let photo_id = scheduled.job.photo_id;
                let candidate = photo_id != ticket.document_id;
                let completion = run_scheduled_preview(
                    scheduled,
                    abandoned.contains(&ticket.document_id) || abandoned.contains(&photo_id),
                    &mut neural,
                    &sink,
                    (&pipeline, &luts),
                    if candidate {
                        &mut candidate_cache
                    } else {
                        &mut preview_cache
                    },
                );
                if previews.finish(ticket, completion) {
                    // A preempted comparison waits to run again.
                    drop(requests_to_self.send(WorkerRequest::PreviewAvailable));
                }
            }
            WorkerRequest::SampleWhiteBalance(mut job) => {
                neural.route_job(&mut *job, &preview_cache, false);
                process_white_balance_sample(*job, &sink, &pipeline, &mut preview_cache);
            }
            WorkerRequest::SampleColorMixer(mut job) => {
                neural.route_job(&mut *job, &preview_cache, false);
                mixer_sample::process_mixer_sample(&job, &sink, &pipeline, &mut preview_cache);
            }
            WorkerRequest::SampleTone(mut job) => {
                neural.route_job(&mut *job, &preview_cache, false);
                tone_sample::process_tone_sample(&job, &sink, &pipeline, &mut preview_cache);
            }
            WorkerRequest::SampleColorRange(mut job) => {
                neural.route_job(&mut *job, &preview_cache, false);
                range_jobs::process_color_sample(*job, &sink, &pipeline, &mut preview_cache);
            }
            WorkerRequest::FindRetouchSource(mut job) => {
                neural.route_job(&mut *job, &preview_cache, false);
                retouch_source::process_retouch_source(&job, &sink, &pipeline, &mut preview_cache);
            }
            WorkerRequest::RenderMaskOverlay(mut job) => {
                neural.route_job(&mut *job, &preview_cache, false);
                range_jobs::process_mask_overlay(*job, &sink, &pipeline, &mut preview_cache);
            }
            WorkerRequest::RenderHeadroomOverlay(mut job) => {
                neural.route_job(&mut *job, &preview_cache, false);
                let pipeline = pipeline.clone().with_luts(luts.load_for(&job.recipe).0);
                headroom_job::process_headroom_overlay(*job, &sink, &pipeline, &mut preview_cache);
            }
            WorkerRequest::RenderMaskProxy(mut job) => {
                neural.route_job(&mut *job, &preview_cache, false);
                mask_proxy::process_mask_proxy(*job, &sink, &pipeline, &mut preview_cache);
            }
            WorkerRequest::RunCommand(mut job) => {
                neural.route_job(&mut *job, &preview_cache, false);
                command_job::process_command(*job, &sink, &pipeline, &mut preview_cache);
            }
            WorkerRequest::FitCameraLook(job) => {
                camera_look_worker::submit(&camera_looks, job, &sink)
            }
            WorkerRequest::EstimateNoise(job) => noise_worker::submit(&noise_profiles, job, &sink),
            WorkerRequest::Export(job) => export_worker::submit(&exports, job, &sink),
            WorkerRequest::NeuralFinished(result) => {
                neural.finish(*result, &mut preview_cache, &sink);
            }
            WorkerRequest::AbandonDocument(document_id) => {
                neural.abandon(document_id);
                abandoned.insert(document_id);
                preview_cache.clear_document(document_id);
                candidate_cache = PreviewCache::default();
            }
            WorkerRequest::ReleaseComparison(_) => {
                preview_cache.release_lane(PreviewLane::Comparison);
                candidate_cache = PreviewCache::default();
            }
            WorkerRequest::Shutdown => break,
        };
    }
}

/// Develop one preview taken from the mailbox. A preview of an abandoned
/// document or photo (its request carries no id, so the loop cannot drop it
/// early) is cancelled without work. Previews, unlike samples, may start the
/// background neural pass, except a candidate's: there is one pass at a time and
/// it belongs to the edit, so a candidate is shown with the classic stand-in.
fn run_scheduled_preview(
    scheduled: ScheduledPreview,
    abandoned: bool,
    neural: &mut neural_worker::NeuralStage,
    sink: &EventSink<WorkerEvent>,
    (pipeline, luts): (&CpuPipeline, &LutLibrary),
    preview_cache: &mut PreviewCache,
) -> PreviewCompletion {
    let ScheduledPreview {
        mut job,
        cancellation,
    } = scheduled;
    let candidate = job.photo_id != job.ticket.document_id;
    neural.route_job(&mut job, preview_cache, !abandoned && !candidate);
    // The base stays shared and immutable; this job alone gets its request's plugin snapshot.
    // The same attached pipeline supplies the adjusted key and every render stage below.
    let pipeline = pipeline.clone().with_plugins(job.plugins.clone());
    if job.backend == PreviewBackend::Cpu {
        preview_cache.select_cpu();
    }
    if abandoned {
        return PreviewCompletion::Cancelled;
    }
    let process = match (job.backend, job.resolution) {
        (PreviewBackend::GpuBase, _) => process_gpu_base,
        (PreviewBackend::Cpu, PreviewResolution::SourceScale) => process_source_scale_preview,
        (PreviewBackend::Cpu, PreviewResolution::Fit) => process_preview,
    };
    // The frontend asks the library what is wrong with a LUT that is left out.
    let pipeline = pipeline.with_luts(luts.load_for(&job.recipe).0);
    process(job, sink, &cancellation, &pipeline, preview_cache)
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
            Self::Open(job) => Some(job.document_id),
            Self::AbandonDocument(document_id) | Self::ReleaseComparison(document_id) => {
                Some(*document_id)
            }
            Self::Export(job) => Some(job.document_id),
            Self::FitCameraLook(job) => Some(job.document_id),
            Self::EstimateNoise(job) => Some(job.document_id),
            Self::SampleWhiteBalance(job) => Some(job.ticket.document_id),
            Self::SampleColorMixer(job) => Some(job.ticket.document_id),
            Self::SampleTone(job) => Some(job.ticket.document_id),
            Self::SampleColorRange(job) => Some(job.ticket.document_id),
            Self::FindRetouchSource(job) => Some(job.ticket.document_id),
            Self::RenderMaskOverlay(job) => Some(job.ticket.document_id),
            Self::RenderHeadroomOverlay(job) => Some(job.ticket.document_id),
            Self::RenderMaskProxy(job) => Some(job.ticket.document_id),
            Self::RunCommand(job) => Some(job.ticket.document_id),
            Self::NeuralFinished(result) => Some(result.document_id()),
            Self::PreviewAvailable | Self::Shutdown | Self::CaptureDevice { .. } => None,
        }
    }
}

/// Read the photo at `path` and report each part as soon as it is known. Somebody who pages
/// through photos closes most of them before their turn comes, so the work stops between its
/// slow parts once the document is closed.
fn process_open(
    job: &OpenJob,
    sink: &EventSink<WorkerEvent>,
    decoder: &dyn RawDecoder,
    optics: Option<&OpticsService>,
) {
    let OpenJob {
        document_id,
        ref path,
        ref liveness,
    } = *job;
    if liveness.is_stale() {
        return;
    }
    let file_name = display_file_name(path);
    let span = info_span!("desktop.open", document_id, file = %file_name);
    let _guard = span.enter();
    sink.progress(
        document_id,
        JobKind::Open,
        None,
        None,
        "Reading RAW metadata",
    );
    let mut session = match decoder.open(path) {
        Ok(session) => session,
        Err(error) => {
            sink.failure(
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
            sink.failure(
                document_id,
                JobKind::Open,
                None,
                None,
                format!("Could not open {file_name}: {error}"),
            );
            return;
        }
    };
    sink.send(WorkerEvent::MetadataReady {
        document_id,
        info: Box::new(info.clone()),
    });
    let embedded = embedded_lens_profile(&info).map(|profile| profile.summary());
    let profiles = match optics {
        Some(optics) => {
            let query = optics_query_from_info(&info);
            LensProfiles {
                embedded,
                matched: Some(optics.profile_match(&query)),
                choices: optics.manual_candidates(&query),
                database: Some(optics.database_provenance().clone()),
                error: None,
            }
        }
        None => LensProfiles {
            embedded,
            error: Some("The bundled Lensfun database is unavailable".to_owned()),
            ..LensProfiles::default()
        },
    };
    sink.send(WorkerEvent::LensProfilesReady {
        document_id,
        profiles,
    });

    if liveness.is_stale() {
        return;
    }
    process_embedded_placeholder(document_id, info.orientation, session.as_mut(), sink);

    if liveness.is_stale() {
        return;
    }
    sink.progress(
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
            sink.send(WorkerEvent::RawReady {
                document_id,
                frame: Arc::new(frame),
            });
        }
        Err(error) => sink.failure(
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
    sink: &EventSink<WorkerEvent>,
) {
    sink.progress(
        document_id,
        JobKind::Open,
        None,
        None,
        "Loading embedded preview",
    );
    match session.embedded_preview() {
        Ok(Some(preview)) => match decode_placeholder(&preview.bytes, orientation) {
            Ok(image) => sink.send(WorkerEvent::PlaceholderReady { document_id, image },
            ),
            Err(error) => sink.send(WorkerEvent::Warning {
                    document_id,
                    message: format!(
                        "The embedded preview could not be displayed ({error}); RAW development will continue."
                    ),
                },
            ),
        },
        Ok(None) => {}
        Err(error) => sink.send(WorkerEvent::Warning {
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
                sink.send(WorkerEvent::PreviewReady {
                    ticket: job.ticket,
                    resolution: job.resolution,
                    image,
                    histogram: Box::new(histogram),
                    diagnostics,
                });
                PreviewCompletion::Completed
            }
            Err(error) => {
                sink.failure(
                    job.ticket.document_id,
                    JobKind::preview(job.ticket.lane),
                    Some(job.ticket.revision),
                    None,
                    format!("Could not prepare the CPU preview for display: {error}"),
                );
                PreviewCompletion::Failed
            }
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
            info!("CPU preview cancelled after being superseded");
            PreviewCompletion::Cancelled
        }
        Err(error) => {
            sink.failure(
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
    match result {
        Ok(result) => {
            let mut diagnostics = WorkerPreviewDiagnostics::new(
                PreviewBackend::Cpu,
                PreviewResolution::SourceScale,
                options.demosaic,
                PreviewCacheHits {
                    decoded: true,
                    // A kept camera source reports no time for its stages.
                    reconstructed: result.timings.demosaic.is_zero(),
                    ..PreviewCacheHits::default()
                },
            )
            .with_render_result(&result);
            diagnostics.capture_cpu_recovery = preview_cache.capture_recovery().is_some();
            diagnostics.cache_resident_bytes = preview_cache.resident_bytes();
            match WorkerImage::from_display(result.image) {
                Ok(image) => {
                    log_preview_diagnostics(job.ticket, image.width, image.height, diagnostics);
                    sink.send(WorkerEvent::PreviewReady {
                        ticket: job.ticket,
                        resolution: PreviewResolution::SourceScale,
                        image,
                        histogram: Box::new(result.histogram),
                        diagnostics,
                    });
                    PreviewCompletion::Completed
                }
                Err(error) => {
                    sink.failure(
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
            info!("source-scale preview cancelled after being superseded");
            PreviewCompletion::Cancelled
        }
        Err(error) => {
            sink.failure(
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

/// Render the 1:1 image from the camera source that the cache keeps, so an edit after the detail
/// stage does not develop the RAW again. A photo that is too large for that, or has **Local
/// detail** (whose full-size copies need the room), is developed from the RAW without the cache.
fn render_source_scale(
    job: &PreviewJob,
    pipeline: &CpuPipeline,
    preview_cache: &mut PreviewCache,
    cancellation: &CancellationToken,
) -> Result<rohditor_core::RenderResult, PipelineError> {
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

fn process_gpu_base(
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
        timings += reconstructed.timings();
        preview_cache.insert_reconstructed(keys, reconstructed);
    }
    cancellation.checkpoint()?;
    Ok(timings)
}

fn process_white_balance_sample(
    job: WhiteBalanceSampleJob,
    sink: &EventSink<WorkerEvent>,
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
    sink.send(event);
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
        photo_id: job.ticket.document_id,
        frame: Arc::clone(&job.frame),
        recipe: job.recipe.clone(),
        options: job.options,
        plugins: PluginSet::default(),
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

    match job.coordinate {
        Some(coordinate) => {
            sample_camera_native_patch(reconstructed, &job.recipe.geometry, coordinate)
        }
        None => rohditor_core::auto_white_balance_sample(
            reconstructed.image(),
            reconstructed.as_shot_white_balance(),
        )
        .ok_or_else(|| {
            "Could not find a neutral in this photo: too little of it is unclipped, not black and not strongly colored"
                .to_owned()
        }),
    }
}

/// The median camera color around a position `0..1` over the image as shown. Lens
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
        retouch_us = diagnostics.timings.retouch.as_micros(),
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

/// The events every worker job reports besides its result: progress and failure.
impl EventSink<WorkerEvent> {
    fn progress(
        &self,
        document_id: u64,
        job: JobKind,
        revision: Option<u64>,
        export_id: Option<u64>,
        detail: &str,
    ) {
        self.send(WorkerEvent::Progress {
            document_id,
            job,
            revision,
            preview_ticket: None,
            export_id,
            detail: detail.to_owned(),
        });
    }

    fn preview_progress(&self, ticket: PreviewTicket, detail: &str) {
        self.send(WorkerEvent::Progress {
            document_id: ticket.document_id,
            job: JobKind::preview(ticket.lane),
            revision: Some(ticket.revision),
            preview_ticket: Some(ticket),
            export_id: None,
            detail: detail.to_owned(),
        });
    }

    fn failure(
        &self,
        document_id: u64,
        job: JobKind,
        revision: Option<u64>,
        export_id: Option<u64>,
        message: String,
    ) {
        self.send(WorkerEvent::Failed {
            document_id,
            job,
            revision,
            export_id,
            message,
        });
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

#[cfg(test)]
#[path = "plugin_cache_tests.rs"]
mod plugin_cache_tests;

#[cfg(test)]
#[path = "lut_tests.rs"]
mod lut_tests;

#[cfg(test)]
#[path = "source_scale_tests.rs"]
mod source_scale_tests;
