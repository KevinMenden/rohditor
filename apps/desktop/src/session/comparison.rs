//! The before/after comparison: which mode the viewport shows, and the reference lane's worker
//! results.
//!
//! The mode belongs to the session, not to a photo, so it stays while photos are switched. The
//! engine renders the reference; this only starts and stops it and shows its frames.

use gpui::Context;
use rohditor_engine::coordinator::WorkerEvent;
use rohditor_engine::document::PreviewLane;
use rohditor_engine::preview::GpuUpload;
use rohditor_engine::view::{ComparisonMode, ComparisonView, ViewRect};

use super::Session;
use super::display::Display;

impl Session {
    pub const fn comparison(&self) -> ComparisonView {
        self.comparison
    }

    /// The reference frame, once one is shown.
    pub fn reference_display(&self) -> Option<&Display> {
        self.display.reference()
    }

    /// Show `mode`, or stop comparing when it is shown already. The comparison works on the
    /// fitted preview, so Source 1:1 is left; any other zoom stays.
    pub fn toggle_comparison(&mut self, mode: ComparisonMode, cx: &mut Context<Self>) {
        self.comparison.toggle(mode);
        if self.comparison.mode().is_some() {
            self.start_comparison();
            if self
                .document
                .as_ref()
                .is_some_and(|document| document.preview.source_scale_requested)
            {
                self.show_fit(cx);
            }
        } else {
            self.stop_comparison();
        }
        cx.notify();
    }

    /// Put the split divider at `x` in `viewport`.
    pub fn move_divider(&mut self, viewport: ViewRect, x: f32, cx: &mut Context<Self>) {
        self.comparison.move_divider(viewport, x);
        cx.notify();
    }

    /// Stop comparing, for a view the comparison does not support.
    pub(super) fn leave_comparison(&mut self) {
        self.comparison.stop();
        self.stop_comparison();
    }

    /// Render the reference of the open photo, when comparing.
    pub(super) fn start_comparison(&mut self) {
        if self.comparison.mode().is_none() {
            return;
        }
        if let Some(document) = self.document.as_mut()
            && !document.is_comparing()
        {
            document.start_comparison();
            self.renderer.follow_comparison(document, &mut self.display);
        }
    }

    fn stop_comparison(&mut self) {
        if let Some(document) = self.document.as_mut() {
            document.stop_comparison(&self.renderer.coordinator);
        }
        self.display.sync_reference(None);
    }

    /// Handle a worker result of the reference lane. Any other event is handed back.
    pub(super) fn process_reference_event(&mut self, event: WorkerEvent) -> Option<WorkerEvent> {
        let is_reference = |ticket: &rohditor_engine::document::PreviewTicket| {
            ticket.lane == PreviewLane::Reference
        };
        let document_id = match &event {
            WorkerEvent::PreviewReady { ticket, .. }
            | WorkerEvent::GpuUploadReady { ticket, .. }
            | WorkerEvent::GpuSpatialFailed { ticket, .. }
                if is_reference(ticket) =>
            {
                ticket.document_id
            }
            _ => return Some(event),
        };
        let document = self
            .document
            .as_mut()
            .filter(|open| open.id == document_id)?;
        let display = &mut self.display;
        match event {
            WorkerEvent::PreviewReady {
                ticket,
                resolution,
                image,
                histogram,
                diagnostics,
            } => {
                if let Some(comparison) = document.comparison.as_mut()
                    && comparison.cpu_frame_ready(
                        ticket,
                        resolution,
                        diagnostics.algorithm,
                        *histogram,
                    )
                {
                    display.sync_reference(Some(comparison));
                    display.show_reference_image(image.width, image.height, &image.pixels);
                }
            }
            WorkerEvent::GpuUploadReady {
                ticket,
                source,
                diagnostics,
                upload_preparation,
            } => {
                self.renderer.run_comparison(
                    document,
                    display,
                    |runtime, coordinator, preview, request| {
                        let upload = GpuUpload {
                            ticket,
                            prepared: *source,
                            diagnostics,
                            upload_preparation,
                        };
                        runtime.install_gpu_upload(coordinator, preview, request, upload)
                    },
                );
            }
            WorkerEvent::GpuSpatialFailed { ticket, message } => {
                if document
                    .comparison
                    .as_ref()
                    .is_some_and(|comparison| comparison.accepts(ticket))
                {
                    self.renderer.run_comparison(
                        document,
                        display,
                        |runtime, coordinator, preview, request| {
                            runtime.handle_gpu_failure(coordinator, preview, request, message)
                        },
                    );
                }
            }
            _ => unreachable!("only reference results get here"),
        }
        None
    }
}
