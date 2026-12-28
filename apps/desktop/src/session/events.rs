//! Runs what the worker's results ask of the frontend.

use rohditor_engine::coordinator::WorkerEvent;
use rohditor_engine::open_document::DocumentEvent;
use rohditor_engine::preview::PreviewRuntime;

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

    fn process_worker_event(&mut self, event: WorkerEvent) {
        // The before's frames must not reach the edit's handlers: they would drop them.
        let Some(event) = self.process_comparison_event(event) else {
            return;
        };
        let render_options = self.renderer.settings.render_options();
        let next = match self.document.as_mut() {
            Some(document) => {
                document.worker_event(event, &self.renderer.coordinator, render_options)
            }
            None => DocumentEvent::of_closed_document(&event),
        };
        self.follow_document_event(next);
    }

    fn follow_document_event(&mut self, event: DocumentEvent) {
        match event {
            DocumentEvent::Handled => {}
            DocumentEvent::QueuePreview => self.queue_preview(),
            DocumentEvent::QueueFirstPreview => {
                self.queue_preview();
                let render_options = self.renderer.settings.render_options();
                let coordinator = &self.renderer.coordinator;
                if self.document.as_mut().is_some_and(|document| {
                    document.start_default_noise_estimate(coordinator, render_options)
                }) {
                    self.queue_preview();
                }
                self.refresh_open_smart_preview();
            }
            DocumentEvent::NoiseEstimated { recipe_changed } => {
                if recipe_changed {
                    self.queue_preview();
                }
                self.refresh_open_smart_preview();
            }
            DocumentEvent::PluginCrashed => {
                self.refresh_plugin_snapshot();
                self.queue_preview();
            }
            DocumentEvent::ShowEmbedded(image) => self.display.show_cpu_image(
                FrameKind::Embedded,
                image.width,
                image.height,
                &image.pixels,
            ),
            DocumentEvent::ShowCpuFrame(image) => {
                if let Some(document) = &self.document {
                    self.display.sync(&document.preview);
                }
                self.display.show_cpu_image(
                    FrameKind::Cpu,
                    image.width,
                    image.height,
                    &image.pixels,
                );
            }
            DocumentEvent::InstallGpuUpload(upload) => {
                if let Some(document) = self.document.as_mut() {
                    self.renderer.run(
                        document,
                        &mut self.display,
                        |runtime, coordinator, preview, request| {
                            let outcome =
                                runtime.install_gpu_upload(coordinator, preview, request, *upload);
                            ((), outcome)
                        },
                    );
                }
            }
            DocumentEvent::GpuFailed { message, refused } => {
                if let Some(document) = self.document.as_mut() {
                    self.renderer.run(
                        document,
                        &mut self.display,
                        |runtime, coordinator, preview, request| {
                            let handle = if refused {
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
            DocumentEvent::MixerChannelPicked(channel) => self.picked_channel = Some(channel),
            DocumentEvent::TonePicked(input) => self.tone_sampled = Some(input),
            DocumentEvent::ColorRangePicked {
                ticket,
                pick,
                sample,
            } => {
                let masks = self.tool.masks_mut();
                if self.document.as_mut().is_some_and(|document| {
                    document.color_range_picked(masks, ticket, pick, sample)
                }) {
                    self.queue_preview();
                }
            }
            DocumentEvent::MaskProxyReady { ticket, proxy } => {
                if let Some(document) = self.document.as_mut() {
                    document.ai_mask_proxy_ready(ticket, proxy, &self.masks);
                }
            }
            DocumentEvent::MaskTint(update) => self.mask_tint.update(update),
            DocumentEvent::HeadroomOverlay(update) => self.headroom.update(update),
        }
    }
}
