//! The frontend's side of the worker: requests go in through it, and events come out.

use std::panic::{AssertUnwindSafe, catch_unwind};
use std::path::{Path, PathBuf};
use std::sync::{Arc, mpsc};
use std::thread::{self, JoinHandle};

use rohditor_core::{ExportSettings, PluginSet, PreviewOptions, RenderOptions, ResolvedDemosaic};
use rohditor_edit::{DemosaicMethod, EditRecipe};
use rohditor_raw::{RawDecoder, RawFrame, RawlerDecoder};

use super::super::scheduler::PreviewMailbox;
use super::gpu_base_job::gpu_may_render;
use super::*;
use crate::camera_look_cache::CameraLookCache;
use crate::document::{PreviewLane, PreviewTicket};
use crate::export_metadata::ExportCredits;
use crate::luts::LutLibrary;
use crate::models::DemosaicModels;
use crate::noise_cache::NoiseCache;
use crate::wake::{EventSink, WakeFn};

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
    /// The neural demosaic models that the worker develops with.
    demosaic_models: DemosaicModels,
}

impl RenderCoordinator {
    /// The demosaic that develops `recipe`: its own method, or else the one of `options`. Never
    /// waits for the neural model: until it is known not to load, it counts as there.
    #[must_use]
    pub fn resolve_demosaic(
        &self,
        recipe: &EditRecipe,
        options: RenderOptions,
    ) -> ResolvedDemosaic {
        let named = (recipe.demosaic.as_ref()).and_then(DemosaicMethod::neural_model);
        let neural_usable = self.demosaic_models.is_usable(named);
        rohditor_core::resolve_demosaic(recipe, options.demosaic, neural_usable)
    }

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

    /// Like [`Self::new`], with a loaded model for [`rohditor_demosaic::DemosaicAlgorithm::Neural`].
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

    /// Start a worker that develops each photo with the models that `demosaic_models` holds then.
    /// Interactive jobs attach their own immutable plugin snapshots, and the LUTs of `luts`.
    pub fn with_demosaic_models(
        wake: WakeFn,
        demosaic_models: DemosaicModels,
        luts: LutLibrary,
    ) -> Result<Self, String> {
        Self::start(
            wake,
            Arc::new(RawlerDecoder::default()),
            demosaic_models,
            luts,
        )
    }

    pub(crate) fn new_with_decoder(
        wake: WakeFn,
        decoder: Arc<dyn RawDecoder>,
        neural: Option<Arc<rohditor_neural::NeuralDemosaicer>>,
        luts: LutLibrary,
    ) -> Result<Self, String> {
        Self::start(wake, decoder, neural.into(), luts)
    }

    fn start(
        wake: WakeFn,
        decoder: Arc<dyn RawDecoder>,
        demosaic_models: DemosaicModels,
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
        let worker_model = demosaic_models.clone();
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
                        worker_model,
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
            demosaic_models,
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

    /// Queue a fit preview with the exact plugin snapshot used for its cache key and render.
    pub fn preview(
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
            Development::Edit,
            frame,
            recipe,
            options,
            PreviewResolution::Fit,
            plugins,
        )
    }

    /// A preview in the comparison lane of the ticket's document, developing the photo
    /// `photo_id`: the document itself, or the candidate it is compared with. `plugins` is its
    /// immutable plugin snapshot.
    #[allow(clippy::too_many_arguments)]
    pub fn comparison_preview(
        &self,
        ticket: PreviewTicket,
        photo_id: u64,
        development: Development,
        frame: Arc<RawFrame>,
        recipe: EditRecipe,
        options: PreviewOptions,
        resolution: PreviewResolution,
        plugins: PluginSet,
    ) -> Result<(), String> {
        debug_assert_eq!(ticket.lane, PreviewLane::Comparison);
        self.cpu_preview(
            ticket,
            photo_id,
            development,
            frame,
            recipe,
            options,
            resolution,
            plugins,
        )
    }

    #[allow(clippy::too_many_arguments)]
    fn cpu_preview(
        &self,
        ticket: PreviewTicket,
        photo_id: u64,
        development: Development,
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
                development,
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

    /// Queue a Source 1:1 preview with an immutable plugin snapshot.
    pub fn source_scale_preview(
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
                development: Development::Edit,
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

    /// Prepare a resident GPU base while retaining the request's plugin snapshot for fallback.
    pub fn prepare_gpu_base(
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
                development: Development::Edit,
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
    /// white, sharing the worker's cached demosaiced base and the plugin snapshot of its adjusted
    /// cache key. The result arrives as [`WorkerEvent::HeadroomOverlayReady`].
    #[allow(clippy::too_many_arguments)]
    pub fn render_headroom_overlay(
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

    /// End a comparison: drop its queued and running work, the levels the worker cached for it and
    /// its own [`Development`], which `first_revision` names. The edit's own cache is untouched.
    pub fn end_comparison(&self, document_id: u64, first_revision: u64) {
        self.cancel_preview(document_id, PreviewLane::Comparison);
        drop(self.requests.send(WorkerRequest::ReleaseComparison(
            document_id,
            first_revision,
        )));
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
