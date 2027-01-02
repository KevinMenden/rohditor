#![allow(clippy::unwrap_used)]
use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant};

use rohditor_core::default_recipe;
use rohditor_edit::NormalizedCropRect;

use super::*;
use crate::coordinator::{JobKind, fake_frame};
use crate::document::PreviewIntent;
use crate::preview_cache::PreviewCacheHits;

mod candidate;
mod demosaic;
mod gpu;
mod source_scale;

const TIMEOUT: Duration = Duration::from_secs(30);

fn document_with(recipe: EditRecipe) -> OpenDocument {
    let mut document = OpenDocument::opening(7, PathBuf::from("fixture.arw"), recipe, None);
    document.raw_ready(Arc::new(fake_frame()));
    document
}

/// A photo as the app opens it: the recipe is the document's own default recipe, with the
/// camera's white balance.
fn document() -> OpenDocument {
    let mut document = document_with(default_recipe(None));
    let defaults = document.default_recipe();
    document.edits.replace_clean_baseline(defaults);
    document
}

fn coordinator() -> RenderCoordinator {
    RenderCoordinator::new(crate::wake::noop()).unwrap()
}

fn crop() -> Option<NormalizedCropRect> {
    Some(NormalizedCropRect {
        left: 0.1,
        top: 0.1,
        right: 0.9,
        bottom: 0.9,
    })
}

fn revision(document: &OpenDocument) -> Option<u64> {
    document
        .comparison()
        .and_then(ComparisonPreview::request)
        .map(|request| request.revision)
}

/// Queue the edit's own preview, as a frontend does after an edit.
fn queue_edit(
    document: &OpenDocument,
    coordinator: &RenderCoordinator,
) -> crate::document::PreviewTicket {
    let ticket = document.ticket();
    coordinator
        .preview(
            ticket,
            document.frame.clone().unwrap(),
            document.edits.recipe().clone(),
            PreviewOptions::default(),
            rohditor_core::PluginSet::default(),
        )
        .unwrap();
    ticket
}

/// What the document made of the events of one run: the frames each lane received.
#[derive(Default)]
struct Delivered {
    /// The newest frame of the comparison lane.
    before: Option<WorkerImage>,
    /// The sizes of all frames of the comparison lane, in order.
    before_sizes: Vec<(usize, usize)>,
    edit: bool,
    edit_cache_hits: Option<PreviewCacheHits>,
}

/// Feed worker events to the document until `done` holds, as a frontend does.
fn drain(
    document: &mut OpenDocument,
    coordinator: &RenderCoordinator,
    delivered: &mut Delivered,
    done: impl Fn(&OpenDocument, &Delivered) -> bool,
) {
    let deadline = Instant::now() + TIMEOUT;
    while !done(document, delivered) {
        assert!(Instant::now() < deadline, "the worker did not deliver");
        for event in coordinator.try_events() {
            if let WorkerEvent::PreviewReady { ticket, .. } = &event
                && ticket.lane == PreviewLane::Comparison
            {
                // A before frame never answers the edit's request.
                assert!(!document.accepts_preview(*ticket, PreviewIntent::CommittedFit));
            }
            let event = match document.comparison_worker_event(event) {
                ComparisonEvent::Handled { image } => {
                    if let Some(image) = image {
                        delivered.before_sizes.push((image.width, image.height));
                        delivered.before = Some(image);
                    }
                    document.follow_comparison(coordinator, PreviewOptions::default());
                    continue;
                }
                ComparisonEvent::Other(event) => event,
            };
            match *event {
                WorkerEvent::PreviewReady {
                    ticket,
                    diagnostics,
                    ..
                } => {
                    assert_eq!(ticket.lane, PreviewLane::Edited);
                    if document.accepts_preview(ticket, PreviewIntent::CommittedFit) {
                        delivered.edit = true;
                        delivered.edit_cache_hits = Some(diagnostics.cache_hits);
                    }
                }
                WorkerEvent::Progress {
                    document_id,
                    job,
                    revision,
                    preview_ticket,
                    export_id,
                    detail,
                } if document_id == document.id => {
                    document.job_progress(job, revision, preview_ticket, export_id, detail);
                }
                WorkerEvent::Failed {
                    document_id,
                    job,
                    message,
                    ..
                } if document_id == document.id => panic!("{job} failed: {message}"),
                _ => {}
            }
        }
        std::thread::sleep(Duration::from_millis(2));
    }
}

#[test]
fn edits_of_the_development_leave_the_before_alone() {
    let coordinator = coordinator();
    let options = PreviewOptions::default();
    let mut document = document();
    assert!(
        !document.follow_comparison(&coordinator, options),
        "not comparing"
    );

    document.start_comparison(BeforeBaseline::Default);
    assert!(document.is_comparing());
    assert!(document.follow_comparison(&coordinator, options));
    assert!(
        !document.follow_comparison(&coordinator, options),
        "unchanged"
    );

    let mut brighter = document.edits.recipe().clone();
    brighter.light.exposure_ev = 1.0;
    assert!(document.edits.set_discrete(brighter));
    assert!(
        !document.follow_comparison(&coordinator, options),
        "the development is not the before's"
    );

    let mut cropped = document.edits.recipe().clone();
    cropped.geometry.crop = crop();
    assert!(document.edits.set_discrete(cropped));
    assert!(
        document.follow_comparison(&coordinator, options),
        "the before follows the crop"
    );
    let before = &document
        .comparison()
        .and_then(ComparisonPreview::request)
        .expect("requested")
        .recipe;
    assert_eq!(before.geometry, document.edits.recipe().geometry);
    assert_eq!(before.light.exposure_ev, 0.0);
}

#[test]
fn switching_the_baseline_renders_again() {
    let coordinator = coordinator();
    let options = PreviewOptions::default();
    let mut opened = default_recipe(None);
    opened.light.exposure_ev = 0.5;
    let mut document = document_with(opened);

    document.start_comparison(BeforeBaseline::Default);
    assert!(document.follow_comparison(&coordinator, options));
    let first = revision(&document);
    let exposure = |document: &OpenDocument| {
        document
            .comparison()
            .and_then(ComparisonPreview::request)
            .map(|request| request.recipe.light.exposure_ev)
    };
    assert_eq!(exposure(&document), Some(0.0));

    document.set_before_baseline(&coordinator, BeforeBaseline::AtOpen);
    assert_eq!(document.before_baseline(), &BeforeBaseline::AtOpen);
    assert!(document.follow_comparison(&coordinator, options));
    assert_eq!(exposure(&document), Some(0.5), "the recipe at open");
    assert!(revision(&document) > first);

    document.set_before_baseline(&coordinator, BeforeBaseline::AtOpen);
    assert!(
        !document.follow_comparison(&coordinator, options),
        "same before"
    );
    document.set_before_baseline(&coordinator, BeforeBaseline::Default);
    assert!(document.follow_comparison(&coordinator, options));
    assert_eq!(exposure(&document), Some(0.0));
}

#[test]
fn the_comparison_is_held_back_during_a_gesture() {
    let coordinator = coordinator();
    let options = PreviewOptions::default();
    let mut document = document();
    let mut delivered = Delivered::default();
    document.start_comparison(BeforeBaseline::Default);
    assert!(document.follow_comparison(&coordinator, options));
    drain(
        &mut document,
        &coordinator,
        &mut delivered,
        |_, delivered| delivered.before.is_some(),
    );
    assert!(document.comparison().unwrap().is_current());
    let shown = revision(&document);

    // A drag that changes the before: the frame stays, but is no longer current.
    document.edits.begin_gesture();
    let mut cropping = document.edits.recipe().clone();
    cropping.geometry.crop = crop();
    assert!(document.edits.set_during_gesture(cropping));
    assert!(!document.follow_comparison(&coordinator, options));
    assert_eq!(revision(&document), shown, "no new request during the drag");
    assert!(!document.comparison().unwrap().is_current());
    assert!(!document.is_settled());

    document.edits.finish_gesture();
    assert!(document.follow_comparison(&coordinator, options));
    assert!(revision(&document) > shown);

    // A drag that leaves the before alone does not touch it.
    drain(
        &mut document,
        &coordinator,
        &mut Delivered::default(),
        |document, _| {
            document
                .comparison()
                .is_some_and(ComparisonPreview::is_current)
        },
    );
    document.edits.begin_gesture();
    let mut exposed = document.edits.recipe().clone();
    exposed.light.exposure_ev = 0.7;
    assert!(document.edits.set_during_gesture(exposed));
    assert!(!document.follow_comparison(&coordinator, options));
    assert!(document.comparison().unwrap().is_current());
}

#[test]
fn a_failure_of_the_before_is_a_warning_and_never_the_documents_error() {
    let coordinator = coordinator();
    let mut document = document();
    document.start_comparison(BeforeBaseline::Default);
    assert!(document.follow_comparison(&coordinator, PreviewOptions::default()));
    let latest = revision(&document);

    document.job_failed(
        JobKind::Comparison,
        latest.map(|r| r + 1),
        None,
        "old".to_owned(),
    );
    assert!(document.warning.is_none(), "a stale failure is dropped");
    document.job_failed(JobKind::Comparison, latest, None, "no memory".to_owned());
    assert!(document.error.is_none());
    assert_eq!(
        document.warning.as_deref(),
        Some("The comparison could not be rendered: no memory")
    );
}

#[test]
fn each_lane_gets_its_own_frame_and_the_before_reuses_the_edits_sensor_work() {
    let coordinator = coordinator();
    let options = PreviewOptions::default();
    let mut document = document();
    let mut brighter = document.edits.recipe().clone();
    brighter.light.exposure_ev = 0.8;
    assert!(document.edits.set_discrete(brighter));

    // The edit first: the before then finds its sensor work in the worker's cache.
    queue_edit(&document, &coordinator);
    document.start_comparison(BeforeBaseline::Default);
    assert!(document.follow_comparison(&coordinator, options));
    let mut delivered = Delivered::default();
    drain(
        &mut document,
        &coordinator,
        &mut delivered,
        |_, delivered| delivered.edit && delivered.before.is_some(),
    );

    let comparison = document.comparison().unwrap();
    assert!(comparison.is_current());
    let diagnostics = comparison
        .preview()
        .diagnostics
        .expect("the before's diagnostics");
    assert!(
        diagnostics.worker.cache_hits.reconstructed,
        "no second sensor development"
    );
    assert!(diagnostics.worker.cache_hits.demosaiced);

    assert_eq!(
        comparison.preview().ticket(0).lane,
        PreviewLane::Comparison,
        "the before is its own lane"
    );
}

#[test]
fn stopping_the_comparison_drops_its_lane_and_keeps_the_edits_work() {
    let coordinator = coordinator();
    let options = PreviewOptions::default();
    let mut document = document();
    let mut delivered = Delivered::default();
    document.start_comparison(BeforeBaseline::Default);
    assert!(document.follow_comparison(&coordinator, options));
    drain(
        &mut document,
        &coordinator,
        &mut delivered,
        |_, delivered| delivered.before.is_some(),
    );

    // Cropping needs a new before and a new edit preview.
    let mut cropped = document.edits.recipe().clone();
    cropped.geometry.crop = crop();
    assert!(document.edits.set_discrete(cropped));
    queue_edit(&document, &coordinator);
    assert!(document.follow_comparison(&coordinator, options));
    document.stop_comparison(&coordinator);
    assert!(!document.is_comparing());
    assert!(document.comparison().is_none());

    let mut delivered = Delivered::default();
    drain(
        &mut document,
        &coordinator,
        &mut delivered,
        |_, delivered| delivered.edit,
    );
    assert!(delivered.before.is_none(), "the before was dropped");

    // Comparing again starts a new lane whose tickets cannot be confused with the old one's.
    document.start_comparison(BeforeBaseline::Default);
    assert!(document.follow_comparison(&coordinator, options));
    assert!(revision(&document) > Some(0));
    drain(
        &mut document,
        &coordinator,
        &mut delivered,
        |_, delivered| delivered.before.is_some(),
    );
}
