//! Runs the engine's preview operations for the open photo.

use std::time::Duration;

use rohditor_core::{PluginSet, PreviewOptions};
use rohditor_engine::coordinator::RenderCoordinator;
use rohditor_engine::open_document::OpenDocument;
use rohditor_engine::preview::{
    DocumentPreview, PreviewOutcome, PreviewRequest, PreviewRuntime, ProcessorPreference,
    WgpuContext,
};
use rohditor_engine::settings::AppSettings;

use super::display::DisplaySlot;

pub struct Renderer {
    pub coordinator: RenderCoordinator,
    pub settings: AppSettings,
    /// Latest committed registry snapshot, cloned into each interactive request.
    plugins: PluginSet,
    runtime: PreviewRuntime,
}

impl Renderer {
    /// `gpu` is the device previews render on; without one, or with the CPU `processor`, the CPU
    /// renders previews.
    pub fn new(
        coordinator: RenderCoordinator,
        settings: AppSettings,
        plugins: PluginSet,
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
            plugins,
            runtime,
        }
    }

    /// The adapter previews render on, or that the CPU does.
    pub fn processor(&self) -> String {
        let adapter = self
            .runtime
            .gpu()
            .map(|gpu| gpu.processor().capabilities().adapter_name.clone());
        processor_label(self.runtime.preference(), adapter)
    }

    pub const fn runtime(&self) -> &PreviewRuntime {
        &self.runtime
    }

    /// Replace the registry snapshot after a lifecycle commit. Call this before queueing the next
    /// preview so its new ticket rejects results rendered with the previous generations.
    pub fn set_plugins(&mut self, plugins: PluginSet) {
        self.plugins = plugins;
    }

    /// The latest committed snapshot, for exports and headroom requests.
    pub const fn plugins(&self) -> &PluginSet {
        &self.plugins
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
            plugins: self.plugins.clone(),
            dragging: document.edits.gesture_active(),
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

    /// Bring the comparison's before in line with the edit, and show it when the GPU rendered it.
    /// Cheap while nothing it shows changed, so it follows every preview operation of the edit.
    pub fn follow_comparison(&mut self, document: &mut OpenDocument, display: &mut DisplaySlot) {
        let options = self.preview_options();
        document.follow_comparison_with_plugins(
            &mut self.runtime,
            &self.coordinator,
            options,
            &self.plugins,
        );
        if let Some(comparison) = document.comparison() {
            display.sync_before(comparison.preview());
            // Another demosaic was chosen: the frame of the last one must not stay under its name.
            if comparison.preview().source.is_none() {
                display.clear_before();
            }
        }
    }

    /// Advance the histogram readback and completion tracking of the displayed GPU frame, and
    /// its copy (and the before's) where GPU frames are shown as copies; returns when to ask
    /// again.
    pub fn poll(
        &mut self,
        document: &mut OpenDocument,
        display: &mut DisplaySlot,
    ) -> Option<Duration> {
        let completion = self.runtime.poll_completion(&mut document.preview);
        let histogram = self
            .runtime
            .poll_histogram(&mut document.preview, document.edits.revision());
        let copy = if display.copies()
            && let Some(gpu) = self.runtime.gpu()
        {
            let clipping = display.clipping.overlay_for_copies(gpu.context());
            let poll = self
                .runtime
                .poll_display_copy(&mut document.preview, clipping);
            if let Some(copy) = &poll.copy {
                display.show_copy(copy);
            }
            let before = document.poll_comparison_copy(&self.runtime);
            if let Some(copy) = &before.copy {
                display.show_before_copy(copy);
            }
            [poll.repaint_after, before.repaint_after]
        } else {
            [None, None]
        };
        [completion, histogram.repaint_after, copy[0], copy[1]]
            .into_iter()
            .flatten()
            .min()
    }

    /// Let go of the GPU.
    pub fn release_gpu(&mut self) {
        self.runtime = PreviewRuntime::new(ProcessorPreference::Cpu, None);
    }
}

/// The status bar's name of the processor. A CPU run that was not asked for says why, so a
/// machine without a usable GPU is not mistaken for a slow one.
fn processor_label(preference: ProcessorPreference, adapter: Option<String>) -> String {
    match (adapter, preference) {
        (Some(adapter), _) => adapter,
        (None, ProcessorPreference::Cpu) => "CPU".to_owned(),
        (None, _) => "CPU (no usable GPU found)".to_owned(),
    }
}

#[cfg(test)]
mod processor_label_tests {
    use super::*;

    #[test]
    fn names_the_adapter_when_there_is_one() {
        let label = processor_label(ProcessorPreference::Auto, Some("RX 9070 XT".to_owned()));
        assert_eq!(label, "RX 9070 XT");
    }

    #[test]
    fn a_requested_cpu_run_is_plain_cpu() {
        assert_eq!(processor_label(ProcessorPreference::Cpu, None), "CPU");
    }

    #[test]
    fn a_missing_gpu_is_said_to_be_missing() {
        for preference in [ProcessorPreference::Auto, ProcessorPreference::Gpu] {
            assert_eq!(
                processor_label(preference, None),
                "CPU (no usable GPU found)"
            );
        }
    }
}
