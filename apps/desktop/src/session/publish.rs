//! Publishing an album with the engine's [`Publisher`].
//!
//! It takes the place of the batch export (see [`super::batch`]), so that only one of them runs,
//! with the same progress, cancel and result. Once the sidecars are saved, the album is compared
//! with what was published before, and then the new and changed photos are exported.

use std::path::PathBuf;
use std::sync::Arc;

use gpui::{AppContext as _, Context, Task};
use rohditor_core::CpuPipeline;
use rohditor_engine::albums::Album;
use rohditor_engine::batch_export::{BatchExport, BatchSummary};
use rohditor_engine::export_metadata::ExportCredits;
use rohditor_engine::export_presets::ExportPresetStore;
use rohditor_engine::luts::LutStore;
use rohditor_engine::pipeline::session_pipeline;
use rohditor_engine::publish::{PublishPlan, PublishRendering, PublishState, Publisher};
use rohditor_raw::RawlerDecoder;

use super::Session;
use super::batch::{ActiveBatch, UpscaleLoad};

/// What a publish did not export because there was no need or no photo.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PublishedAlbum {
    pub name: String,
    pub up_to_date: usize,
    pub missing: usize,
}

/// What a batch that publishes an album knows besides its progress.
pub(super) struct ActivePublish {
    album: PublishedAlbum,
    /// The album, held back until the queued sidecar saves are on disk.
    waiting: Option<Album>,
    /// Export what is up to date once more too.
    again: bool,
}

impl ActivePublish {
    pub(super) fn into_album(self) -> PublishedAlbum {
        self.album
    }
}

/// What makes a [`Publisher`], to be sent to the background.
struct PublisherParts {
    album: Album,
    presets: ExportPresetStore,
    records: PathBuf,
    credits: ExportCredits,
    config: Option<PathBuf>,
    pipeline: CpuPipeline,
}

impl PublisherParts {
    /// Compare the album with what was published. Reads many files.
    fn plan(self) -> Result<(Publisher, PublishPlan), String> {
        let publisher = Publisher::new(
            &self.album,
            &self.presets,
            &self.records,
            self.credits,
            LutStore::open(self.config.as_deref()),
            self.pipeline,
        )
        .map_err(|error| error.to_string())?;
        let plan = publisher.plan().map_err(|error| error.to_string())?;
        Ok((publisher, plan))
    }
}

impl Session {
    /// Publish `album`, which is linked to a folder: export its new and changed photos, or all of
    /// them `again`. Does nothing while a batch or another publish runs.
    pub fn publish_album(&mut self, album: Album, again: bool, cx: &mut Context<Self>) {
        if self.batch.is_some() {
            return;
        }
        self.save_for_batch(cx);
        let publish = ActivePublish {
            album: PublishedAlbum {
                name: album.name().to_owned(),
                up_to_date: 0,
                missing: 0,
            },
            waiting: Some(album),
            again,
        };
        self.batch = Some(ActiveBatch::new(0, Some(publish)));
        self.begin_publish(cx);
        cx.notify();
    }

    /// How many photos of `album`, which is linked to a folder, a publish would export now.
    pub fn count_unpublished(
        &self,
        album: Album,
        cx: &mut Context<Self>,
    ) -> Task<Result<usize, String>> {
        let parts = self.publisher_parts(album);
        cx.background_spawn(async move {
            let (_, plan) = parts?.plan()?;
            Ok(plan.exported())
        })
    }

    fn publisher_parts(&self, album: Album) -> Result<PublisherParts, String> {
        let records = (self.settings_file.publish_records.clone())
            .ok_or("There is no folder to remember what was published in.")?;
        Ok(PublisherParts {
            album,
            presets: self.export_presets.clone(),
            records,
            credits: self.settings().export_credits().clone(),
            config: self.settings_file.config.clone(),
            pipeline: session_pipeline(None)
                .with_neural_models(self.demosaic_models().current())
                .with_plugins(self.renderer.plugins().clone()),
        })
    }

    /// Compare the album and then export, once no sidecar save is in flight. Called again from
    /// `tick` while waiting.
    pub(super) fn begin_publish(&mut self, cx: &mut Context<Self>) {
        if self.saves.pending() {
            return;
        }
        let publish = (self.batch.as_mut()).and_then(|batch| batch.publish.as_mut());
        let Some((album, again)) =
            publish.and_then(|publish| Some((publish.waiting.take()?, publish.again)))
        else {
            return;
        };
        let parts = (self.saves.check_saved(album.photos().iter()))
            .and_then(|()| self.publisher_parts(album));
        let planned = cx.background_spawn(async move {
            let (publisher, mut plan) = parts?.plan()?;
            if again {
                plan.publish_all_again();
            }
            Ok((publisher, plan))
        });
        cx.spawn(async move |this, cx| {
            let planned = planned.await;
            // Gone only while the application quits.
            let Ok(Some(started)) =
                this.update(cx, |session, cx| session.start_planned(planned, cx))
            else {
                return;
            };
            let started = started.await;
            let _ = this.update(cx, |session, cx| session.publish_started(started, cx));
        })
        .detach();
    }

    /// The album is compared: start the export, unless there is nothing to do.
    fn start_planned(
        &mut self,
        planned: Result<(Publisher, PublishPlan), String>,
        cx: &mut Context<Self>,
    ) -> Option<Task<Result<BatchExport, String>>> {
        let ready = planned.and_then(|(publisher, plan)| {
            let upscale = self.upscale_load(publisher.options())?;
            Ok((publisher, plan, upscale))
        });
        let (publisher, plan, upscale) = match ready {
            Ok(ready) => ready,
            Err(error) => {
                self.end_batch(Err(error), cx);
                return None;
            }
        };
        let batch = self.batch.as_mut()?;
        if let Some(publish) = batch.publish.as_mut() {
            publish.album.up_to_date = plan.count(PublishState::UpToDate);
            publish.album.missing = plan.count(PublishState::Missing);
        }
        let total = plan.exported();
        let cancelled = batch.progress.cancelling;
        if cancelled || total == 0 {
            let summary = BatchSummary {
                total: 0,
                files: Vec::new(),
                cancelled,
            };
            self.end_batch(Ok(summary), cx);
            return None;
        }
        batch.progress.total = total;
        cx.notify();

        let mut rendering = PublishRendering {
            render_options: self.renderer.settings.render_options(),
            backend: self.export_backend(),
            noise_cache: self.renderer.coordinator.noise_cache().cloned(),
            camera_look_cache: self.renderer.coordinator.camera_look_cache().cloned(),
            upscaler: None,
        };
        let wake = self.wake.clone();
        // Starting reads the metadata of the photos and the upscale model.
        Some(cx.background_spawn(async move {
            rendering.upscaler = upscale.map(UpscaleLoad::load).transpose()?;
            let decoder = Arc::new(RawlerDecoder::default());
            (publisher.start(plan, rendering, decoder, wake)).map_err(|error| error.to_string())
        }))
    }

    fn publish_started(&mut self, started: Result<BatchExport, String>, cx: &mut Context<Self>) {
        match started {
            Ok(export) => {
                if let Some(batch) = self.batch.as_mut() {
                    // Cancelled while it was starting.
                    if batch.progress.cancelling {
                        export.cancel();
                    }
                    batch.export = Some(export);
                }
                // Its first events may have come before it was here.
                self.tick(cx);
            }
            Err(error) => self.end_batch(Err(error), cx),
        }
    }
}
