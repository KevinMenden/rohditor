//! Runs the engine's preview operations for the open photo.

use std::time::Duration;

use rohditor_core::PreviewOptions;
use rohditor_engine::coordinator::RenderCoordinator;
use rohditor_engine::open_document::OpenDocument;
use rohditor_engine::preview::{
    DocumentPreview, MessageUpdate, PreviewOutcome, PreviewRequest, PreviewRuntime,
    ProcessorPreference, WgpuContext,
};
use rohditor_engine::settings::AppSettings;

use super::display::DisplaySlot;

pub struct Renderer {
    pub coordinator: RenderCoordinator,
    pub settings: AppSettings,
    runtime: PreviewRuntime,
}

impl Renderer {
    /// `gpu` is the device GPUI renders with; without one, or with the CPU `processor`, the
    /// CPU renders previews.
    pub fn new(
        coordinator: RenderCoordinator,
        settings: AppSettings,
        processor: ProcessorPreference,
        gpu: Option<WgpuContext>,
    ) -> Self {
        let runtime = PreviewRuntime::new(processor, gpu);
        if let Some(gpu) = runtime.gpu() {
            let wgpu = gpu.context();
            let configured = coordinator.configure_capture_device(
                wgpu.adapter.clone(),
                wgpu.device.clone(),
                wgpu.queue.clone(),
                wgpu.target_format,
            );
            if let Err(error) = configured {
                log::error!("the render worker did not take the GPU: {error}");
            }
        }
        Self {
            coordinator,
            settings,
            runtime,
        }
    }

    /// The adapter previews render on, or that the CPU does.
    pub fn processor(&self) -> String {
        self.runtime.gpu().map_or_else(
            || "CPU".to_owned(),
            |gpu| gpu.processor().capabilities().adapter_name.clone(),
        )
    }

    pub const fn runtime(&self) -> &PreviewRuntime {
        &self.runtime
    }

    pub fn gpu_allowed(&self) -> bool {
        self.runtime.preference() != ProcessorPreference::Cpu
    }

    pub fn preview_options(&self) -> PreviewOptions {
        PreviewOptions {
            render: self.settings.render_options(),
            ..PreviewOptions::default()
        }
    }

    pub fn queue_preview(&mut self, document: &mut OpenDocument, display: &mut DisplaySlot) {
        self.run(
            document,
            display,
            |runtime, coordinator, preview, request| {
                ((), runtime.queue_preview(coordinator, preview, request))
            },
        );
    }

    /// Run an engine preview operation and apply its outcome.
    pub fn run<R>(
        &mut self,
        document: &mut OpenDocument,
        display: &mut DisplaySlot,
        operation: impl FnOnce(
            &mut PreviewRuntime,
            &RenderCoordinator,
            &mut DocumentPreview,
            &PreviewRequest,
        ) -> (R, PreviewOutcome),
    ) -> R {
        let request = PreviewRequest {
            frame: document.frame.clone(),
            recipe: document.edits.recipe().clone(),
            revision: document.edits.revision(),
            options: self.preview_options(),
            histogram_always: false,
        };
        let (result, outcome) = operation(
            &mut self.runtime,
            &self.coordinator,
            &mut document.preview,
            &request,
        );
        outcome.error.apply(&mut document.error);
        outcome.warning.apply(&mut document.warning);
        display.sync(&document.preview);
        self.follow_comparison(document, display);
        result
    }

    /// Keep the comparison's reference in line with the edit, after any preview operation of the
    /// edit. Cheap while the reference is unchanged.
    pub fn follow_comparison(&mut self, document: &mut OpenDocument, display: &mut DisplaySlot) {
        let changed = document.update_comparison(self.preview_options());
        if let Some(comparison) = document.comparison.as_mut() {
            let outcome = self.runtime.queue_comparison(
                &self.coordinator,
                &document.preview,
                comparison,
                changed,
            );
            apply_comparison_outcome(document, outcome);
        }
        display.sync_reference(document.comparison.as_ref());
    }

    /// Run an engine preview operation on the comparison's reference, if one is shown.
    pub fn run_comparison(
        &mut self,
        document: &mut OpenDocument,
        display: &mut DisplaySlot,
        operation: impl FnOnce(
            &mut PreviewRuntime,
            &RenderCoordinator,
            &mut DocumentPreview,
            &PreviewRequest,
        ) -> PreviewOutcome,
    ) {
        let Some(comparison) = document.comparison.as_mut() else {
            return;
        };
        let Some(request) = comparison.request().cloned() else {
            return;
        };
        let outcome = operation(
            &mut self.runtime,
            &self.coordinator,
            comparison.preview_mut(),
            &request,
        );
        apply_comparison_outcome(document, outcome);
        display.sync_reference(document.comparison.as_ref());
    }

    /// Advance the histogram readback and completion tracking of the displayed GPU frame; returns
    /// when to ask again.
    pub fn poll(&mut self, document: &mut OpenDocument) -> Option<Duration> {
        let completion = self.runtime.poll_completion(&mut document.preview);
        let histogram = self
            .runtime
            .poll_histogram(&mut document.preview, document.edits.revision());
        [completion, histogram.repaint_after]
            .into_iter()
            .flatten()
            .min()
    }

    /// Let go of the GPU.
    pub fn release_gpu(&mut self) {
        self.runtime = PreviewRuntime::new(ProcessorPreference::Cpu, None);
    }
}

/// The comparison is an aid: its failures are warnings, and the edit's error stays.
fn apply_comparison_outcome(document: &mut OpenDocument, outcome: PreviewOutcome) {
    if let MessageUpdate::Set(message) = outcome.error {
        document.warning = Some(format!("The comparison could not be rendered: {message}"));
    }
    outcome.warning.apply(&mut document.warning);
}
