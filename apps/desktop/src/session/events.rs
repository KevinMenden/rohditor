//! Translates render-worker events into document state.

use rohditor_engine::coordinator::WorkerEvent;
use rohditor_engine::document::PreviewTicket;
use rohditor_engine::open_document::OpenDocument;
use rohditor_engine::preview::{GpuUpload, PreviewRuntime, PreviewSource};
use rohditor_engine::tools::ColorPick;

use super::Session;
use super::display::FrameKind;

impl Session {
    pub(super) fn process_worker_events(&mut self) {
        let events: Vec<_> = self.renderer.coordinator.try_events().collect();
        if events.is_empty() {
            return;
        }
        for event in events {
            self.process_worker_event(event);
        }
        // The before may have waited for the edit's preview, which arrived or failed.
        if let Some(document) = self.document.as_mut() {
            self.renderer.follow_comparison(document, &mut self.display);
        }
    }

    pub(super) fn current(&mut self, document_id: u64) -> Option<&mut OpenDocument> {
        self.document.as_mut().filter(|open| open.id == document_id)
    }

    fn white_balance_picked(&mut self, ticket: PreviewTicket, sample: Result<[f32; 3], String>) {
        if self
            .current(ticket.document_id)
            .is_some_and(|document| document.white_balance_picked(ticket, sample))
        {
            self.queue_preview();
        }
    }

    fn process_worker_event(&mut self, event: WorkerEvent) {
        // The before's frames must not reach the edit's handlers: they would drop them.
        let Some(event) = self.process_comparison_event(event) else {
            return;
        };
        match event {
            WorkerEvent::Progress {
                document_id,
                job,
                revision,
                preview_ticket,
                export_id,
                detail,
            } => {
                if let Some(document) = self.current(document_id) {
                    document.job_progress(job, revision, preview_ticket, export_id, detail);
                }
            }
            WorkerEvent::MetadataReady { document_id, info } => {
                if let Some(document) = self.current(document_id) {
                    document.metadata_ready(*info);
                }
            }
            WorkerEvent::LensProfilesReady {
                document_id,
                profiles,
            } => {
                if let Some(document) = self.current(document_id) {
                    document.lens_profiles_ready(profiles);
                }
            }
            WorkerEvent::PlaceholderReady { document_id, image } => {
                if let Some(document) = self.current(document_id)
                    && !document
                        .preview
                        .source
                        .is_some_and(PreviewSource::is_developed)
                {
                    document.preview.source = Some(PreviewSource::Embedded);
                    self.display.show_cpu_image(
                        FrameKind::Embedded,
                        image.width,
                        image.height,
                        &image.pixels,
                    );
                }
            }
            WorkerEvent::RawReady { document_id, frame } => {
                let render_options = self.renderer.settings.render_options();
                if let Some(document) =
                    (self.document.as_mut()).filter(|open| open.id == document_id)
                {
                    document.raw_ready(frame);
                    // What is stored goes into the first preview, so it is not rendered twice.
                    document.use_cached_noise_estimate(&self.renderer.coordinator, render_options);
                    document.use_cached_camera_look(&self.renderer.coordinator);
                    self.queue_preview();
                    if let Some(document) = self.document.as_mut()
                        && document.start_default_noise_estimate(
                            &self.renderer.coordinator,
                            render_options,
                        )
                    {
                        self.queue_preview();
                    }
                }
                if self.current(document_id).is_some() {
                    self.refresh_open_smart_preview();
                }
            }
            WorkerEvent::PreviewReady {
                ticket,
                resolution,
                image,
                histogram,
                diagnostics,
            } => {
                let Some(document) = self
                    .document
                    .as_mut()
                    .filter(|open| open.id == ticket.document_id)
                else {
                    return;
                };
                if !document.install_cpu_frame(ticket, resolution, *histogram, diagnostics) {
                    return;
                }
                self.display.sync(&document.preview);
                self.display.show_cpu_image(
                    FrameKind::Cpu,
                    image.width,
                    image.height,
                    &image.pixels,
                );
            }
            WorkerEvent::GpuUploadReady {
                ticket,
                source,
                diagnostics,
                upload_preparation,
            } => {
                if let Some(document) = self
                    .document
                    .as_mut()
                    .filter(|open| open.id == ticket.document_id)
                {
                    let display = &mut self.display;
                    self.renderer.run(
                        document,
                        display,
                        |runtime, coordinator, preview, request| {
                            let upload = GpuUpload {
                                ticket,
                                prepared: *source,
                                diagnostics,
                                upload_preparation,
                            };
                            let outcome =
                                runtime.install_gpu_upload(coordinator, preview, request, upload);
                            ((), outcome)
                        },
                    );
                }
            }
            WorkerEvent::GpuSpatialFailed {
                ticket,
                message,
                routing,
            } => {
                if let Some(document) = self
                    .document
                    .as_mut()
                    .filter(|document| document.ticket() == ticket)
                {
                    let display = &mut self.display;
                    self.renderer.run(
                        document,
                        display,
                        |runtime, coordinator, preview, request| {
                            let handle = if routing {
                                PreviewRuntime::handle_gpu_refusal
                            } else {
                                PreviewRuntime::handle_gpu_failure
                            };
                            let outcome = handle(runtime, coordinator, preview, request, message);
                            ((), outcome)
                        },
                    );
                }
            }
            WorkerEvent::ExportReady {
                document_id,
                export_id,
                recipe_revision,
                destination,
                report,
                processor,
                elapsed,
            } => {
                if let Some(document) = self.current(document_id) {
                    document.export_ready(
                        export_id,
                        recipe_revision,
                        &destination,
                        &report,
                        &processor,
                        elapsed,
                    );
                }
            }
            WorkerEvent::NoiseProfileReady {
                document_id,
                result,
            } => {
                let Some(document) = self.current(document_id) else {
                    return;
                };
                if document.noise_profile_ready(result) {
                    self.queue_preview();
                }
                // It waited for the estimate, which is in the noise cache now unless it failed.
                self.refresh_open_smart_preview();
            }
            WorkerEvent::CameraLookReady {
                document_id,
                camera_profile,
                result,
            } => {
                let changed = self
                    .document
                    .as_mut()
                    .filter(|open| open.id == document_id)
                    .is_some_and(|document| {
                        document.camera_look_ready(
                            &self.renderer.coordinator,
                            &camera_profile,
                            result,
                        )
                    });
                if changed {
                    self.queue_preview();
                }
            }
            WorkerEvent::PluginFault {
                document_id,
                message,
            } => {
                if self.current(document_id).is_some() {
                    self.refresh_plugin_snapshot();
                    if let Some(document) = self.current(document_id) {
                        document.warning = Some(message);
                    }
                    self.queue_preview();
                }
            }
            WorkerEvent::CommandFinished {
                document_id,
                run,
                result,
            } => self.plugin_command_finished(document_id, run, result),
            WorkerEvent::Warning {
                document_id,
                message,
            } => {
                if let Some(document) = self.current(document_id) {
                    document.warning = Some(message);
                }
            }
            WorkerEvent::Failed {
                document_id,
                job,
                revision,
                export_id,
                message,
            } => {
                if let Some(document) = self.current(document_id) {
                    document.job_failed(job, revision, export_id, message);
                }
            }
            WorkerEvent::WorkerStopped { message } => {
                if let Some(document) = self.document.as_mut() {
                    document.worker_stopped(message);
                }
            }
            WorkerEvent::WhiteBalanceSampleReady { ticket, sample } => {
                self.white_balance_picked(ticket, Ok(sample));
            }
            WorkerEvent::WhiteBalanceSampleFailed { ticket, message } => {
                self.white_balance_picked(ticket, Err(message));
            }
            WorkerEvent::ColorMixerSampled { ticket, channel } => {
                self.picked_channel = self
                    .current(ticket.document_id)
                    .and_then(|document| document.color_mixer_picked(ticket, channel));
            }
            WorkerEvent::ToneSampled { ticket, input } => {
                self.tone_sampled = self
                    .current(ticket.document_id)
                    .and_then(|document| document.tone_picked(ticket, input));
            }
            WorkerEvent::ColorRangeSampleReady {
                ticket,
                pick,
                sample,
            } => self.mask_color_picked(ticket, pick, Ok(sample)),
            WorkerEvent::ColorRangeSampleFailed { ticket, message } => {
                // What the pick was for does not matter any more.
                self.mask_color_picked(ticket, ColorPick::Replace, Err(message));
            }
            WorkerEvent::RetouchSourceFound {
                document_id,
                id,
                source,
            } => {
                if let Some(document) = self.current(document_id) {
                    document.spot_source_found(id, source);
                }
            }
            WorkerEvent::MaskOverlayReady {
                ticket,
                layer,
                overlay,
            } => self.mask_measured(ticket, layer, Some(*overlay)),
            WorkerEvent::MaskOverlayFailed { ticket, layer, .. } => {
                self.mask_measured(ticket, layer, None);
            }
            WorkerEvent::HeadroomOverlayReady {
                ticket,
                headroom_stops,
                full_frame,
                overlay,
            } => self.headroom_overlay_ready(ticket, headroom_stops, full_frame, *overlay),
            WorkerEvent::HeadroomOverlayFailed {
                ticket,
                headroom_stops,
                full_frame,
                message,
            } => self.headroom_overlay_failed(ticket, headroom_stops, full_frame, &message),
            WorkerEvent::MaskProxyReady { ticket, proxy } => {
                self.ai_mask_proxy_ready(ticket, proxy)
            }
            WorkerEvent::MaskProxyFailed { ticket, message } => {
                self.ai_mask_proxy_failed(ticket, message);
            }
            // The background neural pass finished; show it instead of the stand-in.
            WorkerEvent::NeuralDemosaicReady { document_id } => {
                if let Some(document) = self.current(document_id) {
                    document.preview.neural_ready = true;
                    self.queue_preview();
                }
            }
        }
    }
}
