//! Exporting many photos in the background with the engine's batch queue.
//!
//! Only one batch runs at a time. It reads each photo's saved recipe when it gets to it, so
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
use rohditor_raw::{RawDecoder, RawlerDecoder};
use rohditor_sidecar::PhotoId;

use super::Session;

/// A batch ended: how it went, or why it could not start.
pub struct BatchEnded(pub Result<BatchSummary, String>);

impl EventEmitter<BatchEnded> for Session {}

/// How far the running batch is.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BatchProgress {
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
    progress: BatchProgress,
    /// Probed and ready, but held back until the queued sidecar saves are on disk.
    prepared: Option<PreparedBatch>,
    export: Option<BatchExport>,
}

/// What the batch needs to start, once the photos are probed.
struct PreparedBatch {
    photos: Vec<PhotoNameInfo>,
    pipeline: CpuPipeline,
    decoder: Arc<dyn RawDecoder>,
    options: ExportOptions,
    naming: BatchNaming,
    upscaler: Option<Arc<rohditor_neural::Upscaler>>,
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
        let upscale_load = match options.upscale {
            None => None,
            Some(factor) => {
                let Some(model) = self.active_upscale_model() else {
                    return self.end_batch(Err("No upscale model is installed.".to_owned()), cx);
                };
                if !model.upscale_factors().contains(&factor) {
                    return self.end_batch(
                        Err(format!(
                            "{} does not support {} upscaling.",
                            model.name(),
                            factor.label()
                        )),
                        cx,
                    );
                }
                let backend = if self.settings().cpu_only() {
                    rohditor_neural::Backend::Cpu
                } else {
                    rohditor_neural::Backend::Gpu
                };
                Some((model.clone(), factor, backend))
            }
        };

        // The open photo's latest edits must be in its sidecar when the batch gets to it.
        self.apply_tool(cx);
        self.save_now();
        self.saves.retry();
        self.export_options = options.clone();
        self.refresh_headroom_overlay();
        self.batch_naming = naming.clone();
        self.remember_export_choices();
        self.batch = Some(ActiveBatch {
            progress: BatchProgress {
                total: photos.len(),
                done: 0,
                current: None,
                cancelling: false,
            },
            prepared: None,
            export: None,
        });

        // Reading the photos' metadata, lens database, and optional upscaler takes a while.
        let neural = self.demosaic_model().current();
        let plugins = self.renderer.plugins().clone();
        let config = self.config_directory().map(Path::to_path_buf);
        let prepared = cx.background_spawn(async move {
            let decoder: Arc<dyn RawDecoder> = Arc::new(RawlerDecoder::default());
            let infos: Vec<_> = photos
                .iter()
                .map(|photo| photo_info_for(decoder.as_ref(), photo))
                .collect();
            let upscaler = upscale_load
                .map(|(model, factor, backend)| {
                    rohditor_neural::Upscaler::load_package(&model.path, factor, backend)
                        .map(Arc::new)
                })
                .transpose()
                .map_err(|error| error.to_string());
            let luts = LutStore::open(config.as_deref());
            (
                infos,
                session_pipeline(None)
                    .with_neural_model(neural)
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
                backend: if self.renderer.gpu_allowed() {
                    ExportBackend::PreferGpu
                } else {
                    ExportBackend::Cpu
                },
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

    fn end_batch(&mut self, result: Result<BatchSummary, String>, cx: &mut Context<Self>) {
        self.batch = None;
        cx.emit(BatchEnded(result));
        cx.notify();
    }
}
