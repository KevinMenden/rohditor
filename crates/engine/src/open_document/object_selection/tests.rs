#![allow(clippy::unwrap_used)]
use std::path::PathBuf;
use std::sync::atomic::Ordering;
use std::time::{Duration, Instant};

use rohditor_core::{CancellationToken, default_recipe, render_mask_proxy};
use rohditor_image::{LinearRgbImage, LinearRgbSpace, Orientation};

use super::*;
use crate::coordinator::fake_frame;
use crate::mask_inference::MaskServiceLimits;
use crate::mask_inference::testing::{FakeProvider, SeenPrompt, TIMEOUT};
use crate::tools::{MaskAction, MaskEditMode};

/// A document, the fake interactive model behind a real service, and a Masks tool.
struct Harness {
    document: OpenDocument,
    service: MaskService,
    provider: Arc<FakeProvider>,
    started: std::sync::mpsc::Receiver<()>,
    release: std::sync::mpsc::Sender<()>,
    tool: MaskToolSession,
    /// The photo shown upright and uncropped: display positions are developed ones.
    geometry: OutputGeometry,
}

impl Harness {
    fn new() -> Self {
        let (provider, started, release) = FakeProvider::new();
        let service = MaskService::start(
            provider.clone(),
            MaskServiceLimits::default(),
            crate::wake::noop(),
        )
        .unwrap();
        let path = PathBuf::from("photo.arw");
        let mut document = OpenDocument::opening(3, path, default_recipe(None), None);
        document.raw_ready(Arc::new(fake_frame()));
        Self {
            document,
            service,
            provider,
            started,
            release,
            tool: MaskToolSession::default(),
            geometry: OutputGeometry::new(8, 8, Orientation::Normal, None).unwrap(),
        }
    }

    /// Starts a selection without a worker: [`Self::give_proxy`] plays the worker.
    fn begin(&mut self) {
        self.tool
            .apply_action(&mut self.document.edits, MaskAction::SelectObject);
        let ticket = self.document.ticket();
        self.document.object_selection = Some(ObjectSelection {
            proxy: ProxyState::Rendering(ticket),
            ..ObjectSelection::default()
        });
    }

    fn give_proxy(&mut self) {
        let Some(ObjectSelection {
            proxy: ProxyState::Rendering(ticket),
            ..
        }) = self.document.object_selection
        else {
            panic!("no proxy is awaited");
        };
        self.document
            .ai_mask_proxy_ready(ticket, square_proxy(), &self.service);
    }

    /// Begins, prepares the photo and waits until it is.
    fn prepared() -> Self {
        let mut harness = Self::new();
        harness.begin();
        harness.give_proxy();
        harness.settle();
        harness
    }

    fn click(&mut self, x: f64, y: f64, label: PromptLabel) {
        self.document
            .click_object(&self.service, &self.geometry, (x, y), label);
    }

    /// Hands the document service events until the selection waits for none, as the frontend
    /// does. Returns whether the recipe changed.
    fn settle(&mut self) -> bool {
        let deadline = Instant::now() + TIMEOUT;
        let mut changed = false;
        while self
            .document
            .object_selection
            .as_ref()
            .is_some_and(|selection| selection.job.is_some())
        {
            assert!(Instant::now() < deadline, "the service never answered");
            for event in self.service.try_events() {
                changed |= self.document.ai_mask_event(event, Some(&mut self.tool));
            }
            std::thread::sleep(Duration::from_millis(2));
        }
        changed
    }

    fn status(&self) -> ObjectSelectionStatus {
        self.document.object_selection_status().unwrap()
    }

    fn layers(&self) -> Vec<&rohditor_edit::MaskLayer> {
        self.document.edits.recipe().local.layers.iter().collect()
    }

    fn raster(&self) -> RasterMask {
        match &self.layers()[0].components[0].shape {
            MaskShape::Raster(raster) => raster.clone(),
            other => panic!("expected a raster, got {other:?}"),
        }
    }

    /// The clicks of the last decoder pass and whether it refined an earlier answer.
    fn last_prompt(&self) -> SeenPrompt {
        (self.provider.control.last_prompt.lock().unwrap())
            .clone()
            .unwrap()
    }
}

/// The proxy of an upright, square 8x8 frame, on which the fake model reports clicks exactly.
fn square_proxy() -> Arc<MaskProxy> {
    let image = LinearRgbImage::new(
        8,
        8,
        8 * 3,
        LinearRgbSpace::Rec2020D65,
        vec![0.2; 8 * 8 * 3],
    )
    .unwrap();
    let proxy = render_mask_proxy(&image, Orientation::Normal, 1024, &CancellationToken::new());
    Arc::new(proxy.unwrap())
}

#[test]
fn clicks_before_the_photo_is_prepared_wait_and_the_first_answer_adds_an_object_mask() {
    let mut harness = Harness::new();
    harness.begin();
    harness.click(0.25, 0.25, PromptLabel::Foreground);
    assert_eq!(harness.status(), ObjectSelectionStatus::Preparing);
    assert_eq!(harness.provider.interactive_passes(), (0, 0));

    harness.give_proxy();
    assert!(harness.settle());
    assert_eq!(harness.provider.interactive_passes(), (1, 1));
    assert_eq!(harness.last_prompt(), (vec![(0.25, 0.25, 1.0)], false));
    let layers = harness.layers();
    assert_eq!(layers.len(), 1);
    assert_eq!(layers[0].name, "Object");
    assert_eq!(harness.tool.selected_layer, Some(layers[0].id));
    assert_eq!(
        harness.tool.mode,
        MaskEditMode::PickObject,
        "more clicks can follow"
    );
    // The fake selects the top half; the frame is upright, so the raster's top half too.
    let raster = harness.raster();
    assert_eq!(raster.source, Some(AiMaskKind::Object));
    assert_eq!((raster.width, raster.height), (8, 8));
    assert!(raster.alpha[..32].iter().all(|&alpha| alpha == 255));
    assert!(raster.alpha[32..].iter().all(|&alpha| alpha == 0));
    assert_eq!(harness.status(), ObjectSelectionStatus::Ready { clicks: 1 });
    assert_eq!(harness.document.object_clicks().len(), 1);
}

#[test]
fn the_photo_is_prepared_before_the_first_click_and_clicks_refine_one_mask() {
    let mut harness = Harness::prepared();
    assert_eq!(harness.provider.interactive_passes(), (1, 0));
    assert_eq!(harness.status(), ObjectSelectionStatus::Ready { clicks: 0 });
    assert!(harness.layers().is_empty(), "preparing adds nothing");

    harness.click(0.5, 0.25, PromptLabel::Foreground);
    assert_eq!(harness.status(), ObjectSelectionStatus::Selecting);
    assert!(harness.settle());
    harness.click(0.75, 0.75, PromptLabel::Background);
    harness.settle();
    assert_eq!(
        harness.layers().len(),
        1,
        "the second click refines the first mask"
    );
    assert_eq!(
        harness.last_prompt(),
        (vec![(0.5, 0.25, 1.0), (0.75, 0.75, 0.0)], true)
    );
    assert_eq!(
        harness.provider.interactive_passes(),
        (1, 2),
        "encoded once"
    );
}

#[test]
fn after_an_undo_the_next_click_continues_from_what_is_left() {
    let mut harness = Harness::prepared();
    harness.click(0.5, 0.25, PromptLabel::Foreground);
    harness.settle();
    harness.click(0.75, 0.75, PromptLabel::Background);
    harness.settle();

    // Taking back the second click leaves the first answer, so the clicks go on from there.
    assert!(harness.document.edits.undo());
    harness.click(0.25, 0.5, PromptLabel::Foreground);
    harness.settle();
    assert_eq!(
        harness.last_prompt(),
        (vec![(0.5, 0.25, 1.0), (0.25, 0.5, 1.0)], true)
    );
    assert_eq!(harness.layers().len(), 1);

    // Taking back every click removes the mask: the next click starts a new one.
    assert!(harness.document.edits.undo());
    assert!(harness.document.edits.undo());
    assert!(harness.layers().is_empty());
    harness.click(0.5, 0.5, PromptLabel::Foreground);
    assert!(harness.settle());
    assert_eq!(harness.last_prompt(), (vec![(0.5, 0.5, 1.0)], false));
    assert_eq!(harness.layers().len(), 1);
}

#[test]
fn a_click_that_selects_nothing_is_taken_back() {
    let mut harness = Harness::prepared();
    harness.click(0.5, 0.5, PromptLabel::Background);
    assert!(!harness.settle());
    assert_eq!(harness.status(), ObjectSelectionStatus::NothingFound);
    assert!(harness.layers().is_empty());
    assert!(harness.document.object_clicks().is_empty());

    // The next click starts afresh.
    harness.click(0.5, 0.25, PromptLabel::Foreground);
    assert!(harness.settle());
    assert_eq!(harness.last_prompt(), (vec![(0.5, 0.25, 1.0)], false));
}

#[test]
fn an_answer_during_a_slider_gesture_waits_for_its_end() {
    let mut harness = Harness::prepared();
    harness.document.edits.begin_gesture();
    harness.click(0.5, 0.25, PromptLabel::Foreground);
    assert!(!harness.settle());
    assert!(harness.layers().is_empty());
    assert_eq!(harness.status(), ObjectSelectionStatus::Selecting);

    harness.document.edits.finish_gesture();
    assert!(
        harness
            .document
            .sync_object_selection(Some(&mut harness.tool))
    );
    assert_eq!(harness.layers().len(), 1);
    assert_eq!(harness.status(), ObjectSelectionStatus::Ready { clicks: 1 });
}

#[test]
fn a_missing_model_says_where_it_goes_and_clicks_are_ignored() {
    let mut harness = Harness::new();
    harness.provider.missing.store(true, Ordering::SeqCst);
    harness.begin();
    harness.give_proxy();
    harness.settle();
    assert_eq!(
        harness.status(),
        ObjectSelectionStatus::Failed(AiMaskFailure::ModelMissing {
            path: "/models".to_owned()
        })
    );
    harness.click(0.5, 0.5, PromptLabel::Foreground);
    assert!(harness.document.object_clicks().is_empty());
}

#[test]
fn ending_the_selection_stops_the_model_and_keeps_the_mask() {
    let mut harness = Harness::prepared();
    harness.click(0.5, 0.25, PromptLabel::Foreground);
    harness.settle();
    let kept = harness.document.edits.recipe().clone();

    harness.provider.control.gated.store(true, Ordering::SeqCst);
    // A new photo is encoded, so the gate holds the request until the test lets it go.
    harness.document.path = PathBuf::from("other.arw");
    harness.click(0.75, 0.75, PromptLabel::Background);
    harness.started.recv_timeout(TIMEOUT).unwrap();
    harness.document.end_object_selection(&harness.service);
    harness.release.send(()).unwrap();
    assert_eq!(harness.document.object_selection_status(), None);
    assert_eq!(*harness.document.edits.recipe(), kept);
    // The answer that comes anyway is nobody's.
    std::thread::sleep(Duration::from_millis(20));
    for event in harness.service.try_events() {
        assert!(
            !harness
                .document
                .ai_mask_event(event, Some(&mut harness.tool))
        );
    }
    assert_eq!(*harness.document.edits.recipe(), kept);
}
