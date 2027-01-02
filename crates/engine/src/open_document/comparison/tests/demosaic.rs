//! The edit compared with another demosaic method.

use std::sync::{Condvar, Mutex};

use rohditor_core::{CpuPipeline, RenderOptions};
use rohditor_demosaic::DemosaicAlgorithm;
use rohditor_edit::HighlightMethod;
use rohditor_neural::{ModelId, NeuralDemosaicer, NeuralError, TileRunner, TileTensor};
use rohditor_raw::{PhotometricInterpretation, RawFrame};

use super::candidate::show;
use super::*;
use crate::coordinator::test_support::{
    detailed_frame, flat_neural, flat_neural_of, named_model, sized_frame,
};
use crate::preview::PreviewSource;

const AMAZE: DemosaicMethod = DemosaicMethod::Amaze;
const RCD: DemosaicMethod = DemosaicMethod::Rcd;
const NEURAL: DemosaicMethod = DemosaicMethod::Neural;

/// An edited photo developed with `method`.
fn edited(frame: RawFrame, method: DemosaicMethod) -> OpenDocument {
    let mut document = document();
    document.raw_ready(Arc::new(frame));
    change(&mut document, |recipe| {
        recipe.demosaic = Some(method);
        recipe.light.exposure_ev = 0.4;
    });
    document
}

fn change(document: &mut OpenDocument, change: impl FnOnce(&mut EditRecipe)) {
    let mut recipe = document.edits.recipe().clone();
    change(&mut recipe);
    assert!(document.edits.set_discrete(recipe));
}

fn compare(document: &mut OpenDocument, method: DemosaicMethod) {
    document.start_comparison(BeforeBaseline::Demosaic(method));
}

/// The current edit developed with `method`, rendered without any cache.
fn rendered(document: &OpenDocument, method: DemosaicMethod, source_scale: bool) -> Vec<u8> {
    let frame = document.frame.as_ref().unwrap();
    let recipe = EditRecipe {
        demosaic: Some(method),
        ..document.edits.recipe().clone()
    };
    let pipeline = CpuPipeline::default().with_neural(flat_neural());
    let render = pipeline.options_for(&recipe, RenderOptions::default());
    let image = if source_scale {
        pipeline
            .render_source_scale_preview(
                frame,
                &recipe,
                render,
                &rohditor_core::CancellationToken::new(),
            )
            .unwrap()
            .image
    } else {
        let options = PreviewOptions {
            render,
            ..PreviewOptions::default()
        };
        let rendered = pipeline.render_preview(frame, &recipe, options);
        rendered.unwrap().image
    };
    image.into_data()
}

fn pixels(delivered: Delivered) -> Vec<u8> {
    delivered.before.expect("a frame").pixels
}

/// Whether the other side's last frame was rendered without a new sensor development.
fn reused_development(document: &OpenDocument) -> bool {
    let preview = document.comparison().unwrap().preview();
    let diagnostics = preview.diagnostics.as_ref().unwrap();
    diagnostics.worker.cache_hits.reconstructed
}

fn algorithm(document: &OpenDocument) -> DemosaicAlgorithm {
    let preview = document.comparison().unwrap().preview();
    preview.diagnostics.as_ref().unwrap().worker.algorithm
}

/// Render the edit and return which of its cache levels it found.
fn render_edit(document: &mut OpenDocument, coordinator: &RenderCoordinator) -> PreviewCacheHits {
    let mut delivered = Delivered::default();
    queue_edit(document, coordinator);
    drain(document, coordinator, &mut delivered, |_, delivered| {
        delivered.edit
    });
    delivered.edit_cache_hits.unwrap()
}

#[test]
fn the_other_side_is_the_edit_with_the_other_method() {
    let coordinator = coordinator();
    let mut document = edited(detailed_frame(), RCD);
    change(&mut document, |recipe| {
        recipe.geometry.crop = crop();
        recipe.geometry.straighten_degrees = 2.0;
    });
    compare(&mut document, AMAZE);
    assert_eq!(
        document.compared_demosaic_state(),
        Some(ComparedDemosaic::Developing)
    );

    let first = pixels(show(&mut document, &coordinator));
    assert_eq!(first, rendered(&document, AMAZE, false));
    assert_ne!(first, rendered(&document, RCD, false));
    assert_eq!(algorithm(&document), DemosaicAlgorithm::Amaze);
    assert_eq!(
        document.compared_demosaic_state(),
        Some(ComparedDemosaic::Shown)
    );

    // Unlike a before it follows every edit, once a drag has ended.
    let mut brighter = document.edits.recipe().clone();
    brighter.light.exposure_ev = 1.2;
    assert!(document.edits.set_during_gesture(brighter));
    let options = PreviewOptions::default();
    assert!(!document.follow_comparison(&coordinator, options));
    assert!(!document.comparison().unwrap().is_current());
    document.edits.finish_gesture();
    let second = pixels(show(&mut document, &coordinator));
    assert_eq!(second, rendered(&document, AMAZE, false));
    assert_ne!(second, first);
}

#[test]
fn neither_side_is_demosaiced_again_for_a_color_change_or_by_the_comparison() {
    let coordinator = coordinator();
    let mut document = edited(detailed_frame(), RCD);
    assert!(!render_edit(&mut document, &coordinator).reconstructed);
    compare(&mut document, AMAZE);
    show(&mut document, &coordinator);
    assert!(!reused_development(&document));
    assert!(render_edit(&mut document, &coordinator).adjusted);

    change(&mut document, |recipe| recipe.color.saturation = 0.5);
    show(&mut document, &coordinator);
    assert!(reused_development(&document));
    assert!(render_edit(&mut document, &coordinator).reconstructed);

    document.stop_comparison(&coordinator);
    assert!(render_edit(&mut document, &coordinator).adjusted);
}

#[test]
fn at_source_scale_it_is_a_real_frame_of_the_other_method() {
    const WIDE: (usize, usize) = (3_000, 6);
    let coordinator = coordinator();
    let mut document = edited(sized_frame(WIDE.0, WIDE.1), RCD);
    compare(&mut document, AMAZE);
    assert_eq!(show(&mut document, &coordinator).before_sizes, [(2_560, 5)]);

    assert!(document.preview.request_actual_size());
    assert!(document.follow_comparison(&coordinator, PreviewOptions::default()));
    assert_eq!(
        document.compared_demosaic_state(),
        Some(ComparedDemosaic::AwaitsSourceScale)
    );
    let delivered = show(&mut document, &coordinator);
    assert_eq!(delivered.before_sizes, [WIDE]);
    assert_eq!(pixels(delivered), rendered(&document, AMAZE, true));
    assert_eq!(
        document.comparison().unwrap().preview().source,
        Some(PreviewSource::OneToOneCpu)
    );

    change(&mut document, |recipe| recipe.color.saturation = 0.5);
    let edited = pixels(show(&mut document, &coordinator));
    assert_eq!(edited, rendered(&document, AMAZE, true));
    assert!(reused_development(&document));
}

#[test]
fn another_method_starts_over_so_that_no_frame_gets_its_name() {
    let coordinator = coordinator();
    let mut document = edited(detailed_frame(), RCD);
    compare(&mut document, AMAZE);
    show(&mut document, &coordinator);
    let late = {
        let revision = revision(&document).unwrap();
        document.comparison().unwrap().preview().ticket(revision)
    };

    let malvar = DemosaicMethod::MalvarHeCutler;
    document.set_before_baseline(&coordinator, BeforeBaseline::Demosaic(malvar.clone()));
    let comparison = document.comparison().unwrap();
    assert_eq!(comparison.preview().source, None);
    assert!(!comparison.accepts(late));
    let shown = pixels(show(&mut document, &coordinator));
    assert_eq!(shown, rendered(&document, malvar, false));

    document.set_before_baseline(&coordinator, BeforeBaseline::Default);
    assert_eq!(document.compared_demosaic(), None);
    show(&mut document, &coordinator);
    assert_eq!(algorithm(&document), DemosaicAlgorithm::Rcd);
}

#[test]
fn a_photo_that_cannot_use_the_method_is_compared_with_its_default() {
    let coordinator = coordinator();
    let options = RenderOptions::default();
    let mut document = edited(detailed_frame(), RCD);
    assert!(document.can_compare_demosaic(&coordinator, options, &AMAZE));
    assert!(!document.can_compare_demosaic(&coordinator, options, &NEURAL));
    compare(&mut document, NEURAL);
    show(&mut document, &coordinator);
    assert_eq!(document.before_baseline(), &BeforeBaseline::Default);

    let mut linear = detailed_frame();
    linear.info.photometric_interpretation = PhotometricInterpretation::LinearRaw;
    let document = edited(linear, RCD);
    assert!(!document.can_compare_demosaic(&coordinator, options, &AMAZE));
    assert_eq!(document.demosaic_method(&coordinator, options), None);
}

/// A model that does nothing until it is opened, and then fails if it is `broken`.
#[derive(Clone, Default)]
struct Gate {
    open: Arc<(Mutex<bool>, Condvar)>,
    broken: bool,
}

impl Gate {
    fn open(&self) {
        *self.open.0.lock().unwrap() = true;
        self.open.1.notify_all();
    }
}

impl TileRunner for Gate {
    fn run_tile(&self, input: &TileTensor) -> Result<TileTensor, NeuralError> {
        let open = self.open.0.lock().unwrap();
        drop(self.open.1.wait_while(open, |open| !*open).unwrap());
        if self.broken {
            // A tile of the wrong size.
            return TileTensor::new(3, 1, 1, vec![0.25; 3]);
        }
        let (height, width) = (2 * input.height(), 2 * input.width());
        TileTensor::new(3, height, width, vec![0.25; 3 * height * width])
    }
}

fn with_model(gate: &Gate) -> RenderCoordinator {
    let id = ModelId {
        contract_version: 1,
        sha256: [3; 32],
    };
    let model = NeuralDemosaicer::new(Box::new(gate.clone()), id);
    let neural = Some(Arc::new(model));
    RenderCoordinator::with_neural(crate::wake::noop(), neural, Default::default()).unwrap()
}

/// Run until the other side waits for the neural pass. No frame may arrive before.
fn wait_for_pass(document: &mut OpenDocument, coordinator: &RenderCoordinator) {
    let mut delivered = Delivered::default();
    document.follow_comparison(coordinator, PreviewOptions::default());
    drain(document, coordinator, &mut delivered, |document, _| {
        document.comparison().unwrap().awaits_neural()
    });
    assert!(delivered.before.is_none(), "the stand-in was shown");
    assert_eq!(
        document.compared_demosaic_state(),
        Some(ComparedDemosaic::Developing)
    );
}

#[test]
fn neural_is_awaited_without_a_stand_in_and_then_follows_edits() {
    let gate = Gate::default();
    let coordinator = with_model(&gate);
    let mut document = edited(detailed_frame(), AMAZE);
    compare(&mut document, NEURAL);
    wait_for_pass(&mut document, &coordinator);
    // The edit goes on meanwhile, and is what the other side shows in the end.
    change(&mut document, |recipe| recipe.light.exposure_ev = -0.5);
    wait_for_pass(&mut document, &coordinator);
    render_edit(&mut document, &coordinator);

    gate.open();
    let shown = pixels(show(&mut document, &coordinator));
    assert_eq!(shown, rendered(&document, NEURAL, false));
    assert_eq!(algorithm(&document), DemosaicAlgorithm::Neural);

    change(&mut document, |recipe| recipe.color.saturation = 0.5);
    let edited = pixels(show(&mut document, &coordinator));
    assert_eq!(edited, rendered(&document, NEURAL, false));
    assert!(reused_development(&document));
}

#[test]
fn the_comparison_can_be_started_again_while_its_pass_runs() {
    let gate = Gate::default();
    let coordinator = with_model(&gate);
    let mut document = edited(detailed_frame(), AMAZE);
    for _ in 0..3 {
        compare(&mut document, NEURAL);
        wait_for_pass(&mut document, &coordinator);
        document.stop_comparison(&coordinator);
    }
    compare(&mut document, NEURAL);
    document.follow_comparison(&coordinator, PreviewOptions::default());
    gate.open();
    let shown = pixels(show(&mut document, &coordinator));
    assert_eq!(shown, rendered(&document, NEURAL, false));
}

/// The edit's pass is running when the other side asks for its own, and both arrive.
#[test]
fn the_passes_of_the_two_sides_do_not_cancel_each_other() {
    let gate = Gate::default();
    let coordinator = with_model(&gate);
    let mut document = edited(detailed_frame(), NEURAL);
    queue_edit(&document, &coordinator);
    compare(&mut document, NEURAL);
    wait_for_pass(&mut document, &coordinator);

    gate.open();
    let deadline = Instant::now() + TIMEOUT;
    let (mut edit_ready, mut other_ready) = (false, false);
    while !(edit_ready && other_ready) {
        assert!(Instant::now() < deadline, "a pass was lost");
        for event in coordinator.try_events() {
            match event {
                WorkerEvent::NeuralDemosaicReady { .. } => edit_ready = true,
                WorkerEvent::PreviewReady {
                    ticket,
                    diagnostics,
                    ..
                } if ticket.lane == PreviewLane::Comparison => {
                    assert_eq!(diagnostics.algorithm, DemosaicAlgorithm::Neural);
                    other_ready = true;
                }
                _ => {}
            }
        }
        std::thread::sleep(Duration::from_millis(2));
    }
}

#[test]
fn a_failed_pass_is_told_on_the_other_side_and_leaves_the_edit_usable() {
    let gate = Gate {
        broken: true,
        ..Gate::default()
    };
    let coordinator = with_model(&gate);
    let mut document = edited(detailed_frame(), AMAZE);
    compare(&mut document, NEURAL);
    wait_for_pass(&mut document, &coordinator);
    gate.open();

    let deadline = Instant::now() + TIMEOUT;
    while !matches!(
        document.compared_demosaic_state(),
        Some(ComparedDemosaic::Failed(_))
    ) {
        assert!(Instant::now() < deadline, "the failure was not reported");
        for event in coordinator.try_events() {
            if let ComparisonEvent::Other(event) = document.comparison_worker_event(event) {
                drop(document.worker_event(*event, &coordinator, RenderOptions::default()));
            }
        }
        std::thread::sleep(Duration::from_millis(2));
    }
    assert!(document.error.is_none());
    render_edit(&mut document, &coordinator);
}

#[test]
fn an_edit_that_waits_for_its_own_pass_says_what_it_is_shown_with() {
    let gate = Gate::default();
    let coordinator = with_model(&gate);
    let options = RenderOptions::default();
    let mut document = edited(detailed_frame(), NEURAL);
    change(&mut document, |recipe| {
        recipe.raw.highlights.method = HighlightMethod::Clip;
    });
    let ticket = queue_edit(&document, &coordinator);
    let deadline = Instant::now() + TIMEOUT;
    while document.preview.source.is_none() {
        assert!(Instant::now() < deadline, "the edit was not rendered");
        for event in coordinator.try_events() {
            drop(document.worker_event(event, &coordinator, options));
        }
        std::thread::sleep(Duration::from_millis(2));
    }
    assert_eq!(document.ticket(), ticket);
    assert_eq!(document.neural_stand_in(&coordinator, options), Some(AMAZE));
    gate.open();
}

#[test]
fn an_unloaded_model_is_loaded_in_the_background_before_showing_the_comparison() {
    use crate::models::DemosaicModels;
    use rohditor_neural::LazyDemosaicer;

    let gate = Gate::default();
    let load_gate = gate.clone();
    let id = ModelId {
        contract_version: 1,
        sha256: [4; 32],
    };
    let lazy = LazyDemosaicer::new(move || {
        Ok(Arc::new(NeuralDemosaicer::new(
            Box::new(load_gate.clone()),
            id,
        )))
    });
    let active = DemosaicModels::new(true);
    active.set(Some(lazy));
    let coordinator =
        RenderCoordinator::with_demosaic_models(crate::wake::noop(), active, Default::default())
            .unwrap();
    let mut document = edited(detailed_frame(), AMAZE);
    compare(&mut document, NEURAL);
    wait_for_pass(&mut document, &coordinator);

    gate.open();
    let shown = pixels(show(&mut document, &coordinator));
    assert_eq!(shown, rendered(&document, NEURAL, false));
    assert_eq!(algorithm(&document), DemosaicAlgorithm::Neural);
}

#[test]
fn an_unloaded_model_that_fails_to_load_is_reported_on_the_other_side() {
    use crate::models::DemosaicModels;
    use rohditor_neural::LazyDemosaicer;

    let active = DemosaicModels::new(true);
    active.set(Some(LazyDemosaicer::new(|| Err("damaged".to_owned()))));
    let coordinator =
        RenderCoordinator::with_demosaic_models(crate::wake::noop(), active, Default::default())
            .unwrap();
    let mut document = edited(detailed_frame(), AMAZE);
    compare(&mut document, NEURAL);
    document.follow_comparison(&coordinator, PreviewOptions::default());

    let deadline = Instant::now() + TIMEOUT;
    while !matches!(
        document.compared_demosaic_state(),
        Some(ComparedDemosaic::Failed(_))
    ) {
        assert!(
            Instant::now() < deadline,
            "the load failure was not reported"
        );
        for event in coordinator.try_events() {
            if let ComparisonEvent::Other(event) = document.comparison_worker_event(event) {
                drop(document.worker_event(*event, &coordinator, RenderOptions::default()));
            }
        }
        std::thread::sleep(Duration::from_millis(2));
    }
    assert!(document.error.is_none());
    render_edit(&mut document, &coordinator);
}

/// The edit names one model and is compared with another.
#[test]
fn two_models_are_compared_each_with_its_own_result() {
    let models = [0.25, 0.5]
        .map(|value| rohditor_neural::LazyDemosaicer::new(move || Ok(flat_neural_of(value))));
    let installed = crate::models::DemosaicModels::new(true);
    // An installed model is told apart by its files; here only a loaded one can be.
    assert!(models.iter().all(|model| model.get().is_ok()));
    installed.set_all(models.to_vec());
    let coordinator =
        RenderCoordinator::with_demosaic_models(crate::wake::noop(), installed, Default::default())
            .unwrap();
    let [first, second] = [0.25, 0.5].map(|value| named_model(&flat_neural_of(value)));
    let mut document = edited(detailed_frame(), first.clone());
    let options = RenderOptions::default();
    assert_eq!(document.demosaic_method(&coordinator, options), Some(first));
    compare(&mut document, second.clone());
    assert_eq!(document.compared_demosaic(), Some(second.clone()));
    let other = pixels(show(&mut document, &coordinator));
    assert_eq!(algorithm(&document), DemosaicAlgorithm::Neural);

    // The edit's pass, which the other one did not cancel.
    let deadline = Instant::now() + TIMEOUT;
    let mut edit = None;
    queue_edit(&document, &coordinator);
    while edit.is_none() {
        assert!(Instant::now() < deadline, "the edit was not rendered");
        for event in coordinator.try_events() {
            match event {
                WorkerEvent::NeuralDemosaicReady { .. } => {
                    queue_edit(&document, &coordinator);
                }
                WorkerEvent::PreviewReady {
                    ticket,
                    image,
                    diagnostics,
                    ..
                } if ticket.lane == PreviewLane::Edited
                    && diagnostics.algorithm == DemosaicAlgorithm::Neural =>
                {
                    edit = Some(image.pixels.to_vec());
                }
                _ => {}
            }
        }
        std::thread::sleep(Duration::from_millis(2));
    }
    let with = |value| {
        let pipeline = CpuPipeline::default().with_neural(flat_neural_of(value));
        let (frame, recipe) = (document.frame.as_ref().unwrap(), document.edits.recipe());
        let render = pipeline.options_for(recipe, options);
        let options = PreviewOptions {
            render,
            ..PreviewOptions::default()
        };
        (pipeline.render_preview(frame, recipe, options).unwrap())
            .image
            .into_data()
    };
    assert_eq!(edit, Some(with(0.25)));
    assert_eq!(other, with(0.5));

    // "Use this method": the other side shows the same already.
    change(&mut document, |recipe| recipe.demosaic = Some(second));
    assert!(!document.follow_comparison(&coordinator, PreviewOptions::default()));
    assert!(document.comparison().unwrap().is_current());
}
