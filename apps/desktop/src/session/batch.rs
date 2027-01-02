//! Exporting many photos in the background with the engine's batch queue.
//!
//! Only one batch runs at a time, and none while an album is published, which is a batch too (see
//! [`super::publish`]). It reads each photo's saved recipe when it gets to it, so
//! editing a photo while a batch runs does not change the files of the photos it has done.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use gpui::{AppContext as _, Context, EventEmitter};
use rohditor_core::{CpuPipeline, PhotoNameInfo};
use rohditor_engine::batch_export::{
    BatchEvent, BatchExport, BatchNaming, BatchRequest, BatchSummary, RecipeSource, photo_info_for,
};
use rohditor_engine::export_options::ExportOptions;
use rohditor_engine::luts::LutStore;
use rohditor_engine::pipeline::session_pipeline;
use rohditor_gpu::ExportBackend;
use rohditor_neural::{UpscaleFactor, Upscaler};
use rohditor_raw::{RawDecoder, RawlerDecoder};
use rohditor_sidecar::PhotoId;

use super::Session;
use super::publish::{ActivePublish, PublishedAlbum};

/// A batch ended.
pub struct BatchEnded {
    /// How it went, or why it could not start.
    pub result: Result<BatchSummary, String>,
    /// The album, when the batch published one.
    pub published: Option<PublishedAlbum>,
}

impl EventEmitter<BatchEnded> for Session {}

/// How far the running batch is.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BatchProgress {
    /// 0 while a publish finds out what it has to export.
    pub total: usize,
    /// Photos that were exported, skipped or failed.
    pub done: usize,
    /// The photo being exported.
    pub current: Option<PathBuf>,
    /// Cancel was asked for; the batch stops after the stage it is in.
    pub cancelling: bool,
}

/// The batch that is running. It has no export yet while the photos are being probed.
pub struct ActiveBatch {
    pub(super) progress: BatchProgress,
    /// Probed and ready, but held back until the queued sidecar saves are on disk.
    prepared: Option<PreparedBatch>,
    pub(super) export: Option<BatchExport>,
    /// Set when the batch publishes an album.
    pub(super) publish: Option<ActivePublish>,
}

impl ActiveBatch {
    pub(super) fn new(total: usize, publish: Option<ActivePublish>) -> Self {
        Self {
            progress: BatchProgress {
                total,
                done: 0,
                current: None,
                cancelling: false,
            },
            prepared: None,
            export: None,
            publish,
        }
    }
}

/// The model to upscale the exports with.
pub(super) struct UpscaleLoad {
    package: PathBuf,
    factor: UpscaleFactor,
    backend: rohditor_neural::Backend,
}

impl UpscaleLoad {
    /// Takes a while.
    pub(super) fn load(self) -> Result<Arc<Upscaler>, String> {
        Upscaler::load_package(&self.package, self.factor, self.backend)
            .map(Arc::new)
            .map_err(|error| error.to_string())
    }
}

/// What the batch needs to start, once the photos are probed.
struct PreparedBatch {
    photos: Vec<PhotoNameInfo>,
    pipeline: CpuPipeline,
    decoder: Arc<dyn RawDecoder>,
    options: ExportOptions,
    naming: BatchNaming,
    upscaler: Option<Arc<Upscaler>>,
    luts: LutStore,
}

impl Session {
    pub fn batch(&self) -> Option<&BatchProgress> {
        self.batch.as_ref().map(|batch| &batch.progress)
    }

    /// What the batch dialog chose last, which the next one starts from.
    pub fn batch_naming(&self) -> &BatchNaming {
        &self.batch_naming
    }

    /// Export `photos` with `options` and `naming`, which the next batch dialog then starts from.
    /// Does nothing while another batch runs.
    pub fn start_batch(
        &mut self,
        photos: Vec<PhotoId>,
        options: ExportOptions,
        naming: BatchNaming,
        cx: &mut Context<Self>,
    ) {
        if self.batch.is_some() || photos.is_empty() {
            return;
        }
        let upscale_load = match self.upscale_load(&options) {
            Ok(load) => load,
            Err(error) => return self.end_batch(Err(error), cx),
        };

        self.save_for_batch(cx);
        self.export_options = options.clone();
        self.refresh_headroom_overlay();
        self.batch_naming = naming.clone();
        self.remember_export_choices();
        self.batch = Some(ActiveBatch::new(photos.len(), None));

        // Reading the photos' metadata, lens database, and optional upscaler takes a while.
        let neural = self.demosaic_models().current();
        let plugins = self.renderer.plugins().clone();
        let config = self.config_directory().map(Path::to_path_buf);
        let prepared = cx.background_spawn(async move {
            let decoder: Arc<dyn RawDecoder> = Arc::new(RawlerDecoder::default());
            let infos: Vec<_> = photos
                .iter()
                .map(|photo| photo_info_for(decoder.as_ref(), photo))
                .collect();
            let upscaler = upscale_load.map(UpscaleLoad::load).transpose();
            let luts = LutStore::open(config.as_deref());
            (
                infos,
                session_pipeline(None)
                    .with_neural_models(neural)
                    .with_plugins(plugins),
                decoder,
                upscaler,
                luts,
            )
        });
        cx.spawn(async move |this, cx| {
            let (infos, pipeline, decoder, upscaler, luts) = prepared.await;
            // Gone only while the application quits.
            let _ = this.update(cx, |session, cx| match upscaler {
                Ok(upscaler) => session.prepare_batch(
                    PreparedBatch {
                        photos: infos,
                        pipeline,
                        decoder,
                        options,
                        naming,
                        upscaler,
                        luts,
                    },
                    cx,
                ),
                Err(error) => session.end_batch(Err(error), cx),
            });
        })
        .detach();
        cx.notify();
    }

    /// Queue the save of the open photo's latest edits: a batch reads them from its sidecar.
    pub(super) fn save_for_batch(&mut self, cx: &mut Context<Self>) {
        self.apply_tool(cx);
        self.save_now();
        self.saves.retry();
    }

    /// The model that `options` need for upscaling, or why they cannot be exported with.
    pub(super) fn upscale_load(
        &self,
        options: &ExportOptions,
    ) -> Result<Option<UpscaleLoad>, String> {
        let Some(factor) = options.upscale else {
            return Ok(None);
        };
        let Some(model) = self.active_upscale_model() else {
            return Err("No upscale model is installed.".to_owned());
        };
        if !model.upscale_factors().contains(&factor) {
            return Err(format!(
                "{} does not support {} upscaling.",
                model.name(),
                factor.label()
            ));
        }
        Ok(Some(UpscaleLoad {
            package: model.path.clone(),
            factor,
            backend: if self.settings().cpu_only() {
                rohditor_neural::Backend::Cpu
            } else {
                rohditor_neural::Backend::Gpu
            },
        }))
    }

    pub(super) fn export_backend(&self) -> ExportBackend {
        if self.renderer.gpu_allowed() {
            ExportBackend::PreferGpu
        } else {
            ExportBackend::Cpu
        }
    }

    /// The photos are probed: start the export as soon as the sidecars are saved.
    fn prepare_batch(&mut self, prepared: PreparedBatch, cx: &mut Context<Self>) {
        if let Some(batch) = self.batch.as_mut() {
            batch.prepared = Some(prepared);
        }
        self.begin_batch(cx);
    }

    /// Start the export once no sidecar save is in flight. The batch reads the sidecars from disk,
    /// and `save_now` only queues the open photo's edits. Called again from `tick` while waiting.
    pub(super) fn begin_batch(&mut self, cx: &mut Context<Self>) {
        if self.saves.pending() {
            return;
        }
        let Some(batch) = self.batch.as_mut() else {
            return;
        };
        let Some(PreparedBatch {
            photos,
            pipeline,
            decoder,
            options,
            naming,
            upscaler,
            luts,
        }) = batch.prepared.take()
        else {
            return;
        };
        if batch.progress.cancelling {
            // Cancelled before the first photo.
            let summary = BatchSummary {
                total: batch.progress.total,
                files: Vec::new(),
                cancelled: true,
            };
            return self.end_batch(Ok(summary), cx);
        }
        let ids: Vec<_> = (photos.iter())
            .map(|photo| PhotoId::from_copy(photo.source.clone(), photo.copy))
            .collect();
        if let Err(reason) = self.saves.check_saved(ids.iter()) {
            return self.end_batch(Err(reason), cx);
        }
        let request = naming
            .naming()
            .map_err(|error| error.to_string())
            .map(|naming| BatchRequest {
                photos,
                settings: options.core(),
                naming,
                render_options: self.renderer.settings.render_options(),
                ignore_recipe_demosaic: false,
                backend: self.export_backend(),
                recipe: RecipeSource::Sidecar,
                noise_cache: self.renderer.coordinator.noise_cache().cloned(),
                camera_look_cache: self.renderer.coordinator.camera_look_cache().cloned(),
                upscaler,
                credits: self.renderer.settings.export_credits().clone(),
                luts,
            });
        let wake = self.wake.clone();
        let started = request.and_then(|request| {
            BatchExport::start(request, pipeline, decoder, wake).map_err(|error| error.to_string())
        });
        match started {
            Ok(export) => {
                if let Some(batch) = self.batch.as_mut() {
                    batch.export = Some(export);
                }
                cx.notify();
            }
            Err(error) => self.end_batch(Err(error), cx),
        }
    }

    /// Stop after the stage of the current photo; the batch then ends with what was done.
    pub fn cancel_batch(&mut self, cx: &mut Context<Self>) {
        if let Some(batch) = self.batch.as_mut() {
            batch.progress.cancelling = true;
            if let Some(export) = &batch.export {
                export.cancel();
            }
            cx.notify();
        }
    }

    /// Take over what the batch reported since the last call.
    pub(super) fn process_batch_events(&mut self, cx: &mut Context<Self>) {
        let Some(batch) = self.batch.as_mut() else {
            return;
        };
        let events: Vec<_> = batch
            .export
            .as_ref()
            .map(|export| export.try_events().collect())
            .unwrap_or_default();
        for event in events {
            match event {
                BatchEvent::FileStarted { source, .. } => batch.progress.current = Some(source),
                BatchEvent::FileProgress { .. } => {}
                BatchEvent::FileFinished { index, .. } => batch.progress.done = index + 1,
                BatchEvent::Finished(summary) => return self.end_batch(Ok(summary), cx),
            }
        }
    }

    pub(super) fn end_batch(
        &mut self,
        result: Result<BatchSummary, String>,
        cx: &mut Context<Self>,
    ) {
        let publish = self.batch.take().and_then(|batch| batch.publish);
        cx.emit(BatchEnded {
            result,
            published: publish.map(ActivePublish::into_album),
        });
        cx.notify();
    }
}
