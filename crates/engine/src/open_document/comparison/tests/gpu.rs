//! The before on the GPU: rendered from the resident source of the edit, or on the CPU with a
//! reason. These run on a software adapter too, which the app itself refuses.

use std::sync::MutexGuard;

use rohditor_demosaic::DemosaicAlgorithm;
use rohditor_edit::{
    DemosaicMethod, HighlightMethod, MaskPoint, RetouchMode, RetouchSpot, WhiteBalance,
};
use rohditor_gpu::GpuDisplayReadback;

use super::*;
use crate::coordinator::test_support::{flat_neural, sized_frame};
use crate::preview::{ComparisonRoute, GpuUpload, PreviewRequest, WgpuContext};

const SIZE: (usize, usize) = (48, 32);

/// A frontend with a GPU: it shows the frames of one document.
struct Frontend {
    runtime: PreviewRuntime,
    coordinator: RenderCoordinator,
    document: OpenDocument,
    /// The newest frame of the before that the worker delivered.
    worker_before: Option<WorkerImage>,
    _one_device: MutexGuard<'static, ()>,
}

impl Frontend {
    fn new() -> Self {
        Self::with(coordinator())
    }

    fn with(coordinator: RenderCoordinator) -> Self {
        let one_device = crate::preview_cache::test_support::gpu_test_guard();
        let adapter = rohditor_gpu::request_hardware_adapter().expect("GPU adapter");
        let (device, queue) =
            pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor::default()))
                .expect("GPU device");
        let context = WgpuContext {
            adapter,
            device,
            queue,
            target_format: wgpu::TextureFormat::Rgba8Unorm,
        };
        coordinator
            .configure_capture_device(
                context.adapter.clone(),
                context.device.clone(),
                context.queue.clone(),
                context.target_format,
            )
            .unwrap();
        Self {
            runtime: PreviewRuntime::on_any_adapter(context),
            coordinator,
            document: photo(),
            worker_before: None,
            _one_device: one_device,
        }
    }

    /// Queue the edit's preview and let the before follow, as after every edit.
    fn queue(&mut self) -> bool {
        self.edit_operation(|runtime, coordinator, preview, request| {
            runtime.queue_preview(coordinator, preview, request)
        })
    }

    fn edit_operation(
        &mut self,
        operation: impl FnOnce(
            &mut PreviewRuntime,
            &RenderCoordinator,
            &mut crate::preview::DocumentPreview,
            &PreviewRequest,
        ) -> crate::preview::PreviewOutcome,
    ) -> bool {
        let request = PreviewRequest {
            frame: self.document.frame.clone(),
            recipe: self.document.edits.recipe().clone(),
            revision: self.document.edits.revision(),
            options: PreviewOptions::default(),
            plugins: PluginSet::default(),
            dragging: false,
            histogram_always: false,
        };
        let outcome = operation(
            &mut self.runtime,
            &self.coordinator,
            &mut self.document.preview,
            &request,
        );
        outcome.error.apply(&mut self.document.error);
        self.follow()
    }

    fn follow(&mut self) -> bool {
        self.document.follow_comparison_with_plugins(
            &mut self.runtime,
            &self.coordinator,
            PreviewOptions::default(),
            &PluginSet::default(),
        )
    }

    fn compare(&mut self) -> bool {
        self.document.start_comparison(BeforeBaseline::Default);
        self.follow()
    }

    fn edit(&mut self, change: impl FnOnce(&mut EditRecipe)) {
        let mut recipe = self.document.edits.recipe().clone();
        change(&mut recipe);
        assert!(self.document.edits.set_discrete(recipe));
        self.queue();
    }

    /// Handle worker events until neither side has work left.
    fn settle(&mut self) {
        let deadline = Instant::now() + TIMEOUT;
        while self.document.preview.status.is_some() || !self.document.is_comparison_settled() {
            assert!(Instant::now() < deadline, "the previews did not settle");
            let events: Vec<_> = self.coordinator.try_events().collect();
            for event in events {
                self.handle(event);
            }
            std::thread::sleep(Duration::from_millis(2));
        }
        assert_eq!(self.document.error, None);
    }

    fn handle(&mut self, event: WorkerEvent) {
        let event = match self.document.comparison_worker_event(event) {
            ComparisonEvent::Handled { image } => {
                self.worker_before = image.or(self.worker_before.take());
                return;
            }
            ComparisonEvent::Other(event) => *event,
        };
        match event {
            WorkerEvent::GpuUploadReady {
                ticket,
                source,
                diagnostics,
                upload_preparation,
            } => {
                let upload = GpuUpload {
                    ticket,
                    prepared: *source,
                    diagnostics,
                    upload_preparation,
                };
                self.edit_operation(|runtime, coordinator, preview, request| {
                    runtime.install_gpu_upload(coordinator, preview, request, upload)
                });
            }
            WorkerEvent::PreviewReady {
                ticket,
                resolution,
                histogram,
                diagnostics,
                ..
            } => {
                self.document
                    .install_cpu_frame(ticket, resolution, *histogram, diagnostics);
                self.follow();
            }
            // As the desktop app does.
            WorkerEvent::NeuralDemosaicReady { .. } => {
                self.document.preview.neural_ready = true;
                self.queue();
            }
            WorkerEvent::GpuSpatialFailed { message, .. }
            | WorkerEvent::Failed { message, .. }
            | WorkerEvent::WorkerStopped { message } => panic!("{message}"),
            _ => {}
        }
    }

    fn comparison(&self) -> &ComparisonPreview {
        self.document.comparison().expect("comparing")
    }

    /// The pixels of the edit's GPU frame.
    fn edit_pixels(&self) -> GpuDisplayReadback {
        let pixels = self.runtime.readback_display(&self.document.preview);
        pixels.expect("a GPU frame of the edit")
    }

    /// The pixels of the before's GPU frame.
    fn before_pixels(&self) -> GpuDisplayReadback {
        let pixels = self.runtime.readback_display(self.comparison().preview());
        pixels.expect("a GPU frame of the before")
    }

    fn cpu_reason(&self) -> &str {
        match self.comparison().route() {
            ComparisonRoute::Cpu {
                reason: Some(reason),
            } => reason,
            route => panic!("not on the CPU for a reason: {route:?}"),
        }
    }
}

/// A photo without symmetry, opened with its default recipe.
fn photo() -> OpenDocument {
    let mut frame = sized_frame(SIZE.0, SIZE.1);
    frame.mosaic = (0..SIZE.0 * SIZE.1)
        .map(|index| (4_000 + (index % SIZE.0) * 500 + (index / SIZE.0) * 300) as u16)
        .collect();
    let mut document = OpenDocument::opening(7, PathBuf::from("a.arw"), default_recipe(None), None);
    document.raw_ready(Arc::new(frame));
    let defaults = document.default_recipe();
    document.edits.replace_clean_baseline(defaults);
    document
}

/// The before of `frontend`'s edit, rendered by the CPU worker alone.
fn cpu_before(frontend: &Frontend) -> WorkerImage {
    let coordinator = coordinator();
    let mut document = photo();
    document
        .edits
        .set_discrete(frontend.document.edits.recipe().clone());
    document.start_comparison(BeforeBaseline::Default);
    assert!(document.follow_comparison(&coordinator, PreviewOptions::default()));
    assert_eq!(
        document.comparison().unwrap().route(),
        &ComparisonRoute::Cpu { reason: None },
        "without a GPU there is nothing to explain"
    );
    let mut delivered = Delivered::default();
    drain(
        &mut document,
        &coordinator,
        &mut delivered,
        |_, delivered| delivered.before.is_some(),
    );
    delivered.before.unwrap()
}

/// An edit whose development and framing both differ from the default.
fn develop(recipe: &mut EditRecipe) {
    recipe.light.exposure_ev = 1.0;
    recipe.color.saturation = 0.6;
    recipe.color.white_balance = WhiteBalance::TemperatureTint {
        temperature: 7_500.0,
        tint: 0.1,
    };
    recipe.geometry.crop = crop();
}

#[test]
#[ignore = "requires a GPU adapter; the before shares the edit's GPU source"]
fn the_before_is_rendered_from_the_edits_source_without_the_worker() {
    let mut frontend = Frontend::new();
    frontend.edit(develop);
    frontend.settle();
    let edit = frontend.edit_pixels();
    let edit_ticket = frontend.document.preview.gpu().expect("resident").ticket;
    let requested = frontend.coordinator.preview_queue_stats().requested;

    assert!(frontend.compare(), "rendered at once");
    let comparison = frontend.comparison();
    assert!(comparison.is_current());
    assert_eq!(comparison.route(), &ComparisonRoute::Gpu);
    assert_eq!(
        frontend.coordinator.preview_queue_stats().requested,
        requested,
        "no job, so no second sensor development"
    );

    // It is the picture the CPU renders, and not the edit's.
    let before = frontend.before_pixels();
    let reference = cpu_before(&frontend);
    assert_eq!(
        (before.width as usize, before.height as usize),
        (reference.width, reference.height)
    );
    let codes = before.rgba.as_chunks::<4>().0.iter().flat_map(|p| &p[..3]);
    let difference = codes
        .zip(&reference.pixels)
        .map(|(gpu, cpu)| gpu.abs_diff(*cpu))
        .max();
    assert!(difference <= Some(2), "{difference:?} codes from the CPU");
    assert_ne!(before.rgba, edit.rgba);

    // The edit's frame stays, and neither lane takes the other's results.
    let resident = frontend.document.preview.gpu().expect("still resident");
    assert_eq!(resident.ticket, edit_ticket);
    assert_eq!(frontend.edit_pixels().rgba, edit.rgba);
    let before_ticket = frontend.comparison().preview().gpu().unwrap().ticket;
    assert!(!frontend.comparison().accepts(edit_ticket));
    assert!(
        !(frontend.document).accepts_preview(before_ticket, PreviewIntent::CommittedFit),
        "the before never answers the edit"
    );

    // The next edit renders the same as without a comparison, and leaves the before alone.
    let shown = revision(&frontend.document);
    frontend.edit(|recipe| recipe.light.exposure_ev = 0.0);
    frontend.edit(|recipe| recipe.light.exposure_ev = 1.0);
    assert_eq!(frontend.edit_pixels().rgba, edit.rgba);
    assert_eq!(revision(&frontend.document), shown);
    assert_eq!(frontend.before_pixels().rgba, before.rgba);

    // Stopping the comparison leaves the edit's source in place.
    frontend.document.stop_comparison(&frontend.coordinator);
    assert_eq!(frontend.edit_pixels().rgba, edit.rgba);
}

#[test]
#[ignore = "requires a GPU adapter; the before waits for the edit's GPU source"]
fn the_before_waits_while_the_edits_source_is_prepared() {
    let mut frontend = Frontend::new();
    frontend.document.start_comparison(BeforeBaseline::Default);
    assert!(!frontend.queue(), "the source is not there yet");
    assert_eq!(frontend.comparison().route(), &ComparisonRoute::Awaiting);
    assert!(!frontend.comparison().is_current());
    assert!(!frontend.document.is_comparison_settled());
    frontend.settle();
    assert_eq!(frontend.comparison().route(), &ComparisonRoute::Gpu);

    // A setting that both share needs a new source, and only the edit prepares it.
    let requested = frontend.coordinator.preview_queue_stats().requested;
    frontend.edit(|recipe| recipe.noise_reduction.luminance = 0.5);
    assert_eq!(frontend.comparison().route(), &ComparisonRoute::Awaiting);
    assert!(
        frontend.comparison().preview().gpu_display().is_some(),
        "the last before stays on screen"
    );
    frontend.settle();
    assert_eq!(frontend.comparison().route(), &ComparisonRoute::Gpu);
    assert_eq!(
        frontend.coordinator.preview_queue_stats().requested,
        requested + 1
    );
    assert!(frontend.worker_before.is_none());
}

#[test]
#[ignore = "requires a GPU adapter; edits whose GPU source cannot serve the before"]
fn a_source_that_cannot_serve_the_before_leaves_it_to_the_cpu_with_a_reason() {
    let mut frontend = Frontend::new();
    frontend.edit(|recipe| {
        recipe.retouch.spots.push(RetouchSpot {
            mode: RetouchMode::Clone,
            points: vec![MaskPoint { x: 0.4, y: 0.5 }],
            radius: 0.1,
            feather: 0.5,
            opacity: 1.0,
            source_offset: MaskPoint { x: 0.2, y: 0.0 },
        });
    });
    frontend.compare();
    frontend.settle();
    assert!(frontend.document.preview.gpu().is_some());
    assert!(frontend.cpu_reason().contains("retouch spots"));
    assert!(frontend.worker_before.take().is_some());

    // Clip takes its ceilings from the white balance.
    frontend.edit(|recipe| {
        recipe.retouch.spots.clear();
        recipe.raw.highlights.method = HighlightMethod::Clip;
        develop(recipe);
    });
    frontend.settle();
    assert!(frontend.cpu_reason().contains("white balance"));
    assert!(frontend.worker_before.take().is_some());

    // The GPU takes the before over again as soon as it can.
    frontend.edit(|recipe| recipe.raw.highlights.method = HighlightMethod::Opposed);
    frontend.settle();
    assert_eq!(frontend.comparison().route(), &ComparisonRoute::Gpu);
    assert!(frontend.comparison().is_current());

    // At Source 1:1 there is no fitted source, but a before that is shown already stays.
    assert!(frontend.document.preview.request_actual_size());
    frontend.queue();
    frontend.settle();
    assert_eq!(frontend.comparison().route(), &ComparisonRoute::Gpu);
    frontend.document.stop_comparison(&frontend.coordinator);
    frontend.compare();
    frontend.settle();
    assert!(frontend.cpu_reason().contains("1:1"));
}

#[test]
#[ignore = "requires a GPU adapter; the before after the GPU was switched off"]
fn the_cpu_renders_the_before_again_when_the_gpu_is_switched_off() {
    let mut frontend = Frontend::new();
    frontend.queue();
    frontend.compare();
    frontend.settle();
    assert_eq!(frontend.comparison().route(), &ComparisonRoute::Gpu);

    frontend.edit_operation(|runtime, coordinator, preview, request| {
        runtime.handle_gpu_failure(coordinator, preview, request, "device lost".to_owned())
    });
    assert_eq!(
        frontend.comparison().route(),
        &ComparisonRoute::Cpu { reason: None }
    );
    frontend.settle();
    assert!(frontend.worker_before.is_some());
    assert!(frontend.comparison().preview().gpu_display().is_none());
    assert!(frontend.comparison().is_current());
}

#[test]
#[ignore = "requires a GPU adapter; the edit names its demosaic"]
fn the_edit_and_the_before_are_developed_with_the_method_of_the_edit() {
    let mut frontend = Frontend::new();
    frontend.edit(|recipe| {
        develop(recipe);
        recipe.demosaic = Some(DemosaicMethod::Rcd);
    });
    frontend.settle();
    let resident = frontend.document.preview.gpu().expect("resident");
    assert_eq!(resident.demosaic.algorithm, DemosaicAlgorithm::Rcd);

    assert!(frontend.compare(), "rendered at once");
    assert_eq!(frontend.comparison().route(), &ComparisonRoute::Gpu);
    let before = frontend.comparison().preview().gpu().expect("shared");
    assert_eq!(before.demosaic.algorithm, DemosaicAlgorithm::Rcd);

    // Later edits keep using the source, although the app's default is another method.
    let requested = frontend.coordinator.preview_queue_stats().requested;
    frontend.edit(|recipe| recipe.light.exposure_ev = 0.0);
    frontend.settle();
    assert_eq!(
        frontend.coordinator.preview_queue_stats().requested,
        requested
    );
    frontend.edit(|recipe| recipe.demosaic = None);
    frontend.settle();
    let resident = frontend.document.preview.gpu().expect("resident");
    assert_eq!(resident.demosaic.algorithm, DemosaicAlgorithm::Amaze);
    assert_eq!(frontend.comparison().route(), &ComparisonRoute::Gpu);
}

/// AMaZE is also what stands in for the neural demosaic, but its source must not keep the worker
/// from starting the neural pass.
#[test]
#[ignore = "requires a GPU adapter; the edit chooses the neural demosaic"]
fn choosing_neural_for_a_photo_shown_with_amaze_starts_the_pass() {
    let coordinator = RenderCoordinator::with_neural(
        crate::wake::noop(),
        Some(flat_neural()),
        crate::luts::LutLibrary::default(),
    );
    let mut frontend = Frontend::with(coordinator.unwrap());
    frontend.edit(|recipe| recipe.demosaic = Some(DemosaicMethod::Amaze));
    frontend.settle();
    frontend.edit(|recipe| recipe.demosaic = Some(DemosaicMethod::Neural));
    let deadline = Instant::now() + TIMEOUT;
    let shown = |frontend: &Frontend| {
        let resident = frontend.document.preview.gpu().expect("resident");
        resident.demosaic.algorithm
    };
    while shown(&frontend) != DemosaicAlgorithm::Neural {
        assert!(Instant::now() < deadline, "the neural pass never came");
        frontend.settle();
        let events: Vec<_> = frontend.coordinator.try_events().collect();
        for event in events {
            frontend.handle(event);
        }
        std::thread::sleep(Duration::from_millis(2));
    }
}
