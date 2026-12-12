//! Object selection through the service: one encoding per photo and model, one decoder pass per
//! click.

#![allow(clippy::unwrap_used)]
use std::sync::atomic::Ordering;

use rohditor_image::DisplayColorSpace;
use rohditor_neural::PromptPoint;

use super::testing::SeenPrompt;
use super::tests::{Fixture, failed};
use super::*;

/// A request on a square 4x4 proxy (the fake model reports clicks exactly on square ones).
fn select(photo: &str, prompt: Option<Prompt>) -> SelectRequest {
    let proxy =
        DisplayRgbImage::new(4, 4, 4 * 3, DisplayColorSpace::SRGB, vec![100; 4 * 4 * 3]).unwrap();
    SelectRequest {
        photo: photo.into(),
        proxy: Arc::new(proxy),
        model: None,
        prompt,
    }
}

fn click(x: f32, y: f32) -> Option<Prompt> {
    Some(Prompt {
        points: vec![PromptPoint::foreground(x, y)],
        previous: None,
    })
}

fn selected(event: MaskEvent) -> Arc<Selection> {
    match event {
        MaskEvent::Selected { result, .. } => result,
        other => panic!("expected a selection, got {other:?}"),
    }
}

impl Fixture {
    fn select(&self, request: SelectRequest) -> MaskEvent {
        self.service.select(request);
        self.finished(1).pop().unwrap()
    }

    fn last_prompt(&self) -> SeenPrompt {
        self.provider
            .control
            .last_prompt
            .lock()
            .unwrap()
            .clone()
            .unwrap()
    }
}

#[test]
fn a_photo_is_encoded_once_and_every_click_only_decodes() {
    let fixture = Fixture::new();
    fixture.service.select(select("a.arw", None));
    let events = fixture.finished(1);
    assert!(matches!(
        events[..],
        [
            MaskEvent::Progress {
                stage: MaskStage::LoadingModel,
                ..
            },
            MaskEvent::Progress {
                stage: MaskStage::Encoding,
                ..
            },
            MaskEvent::Selected { .. }
        ]
    ));
    let prepared = selected(events.last().unwrap().clone());
    assert!(prepared.mask.is_none() && !prepared.from_cache);
    assert_eq!(fixture.provider.interactive_passes(), (1, 0));

    let answer = selected(fixture.select(select("a.arw", click(0.25, 0.75))));
    assert!(answer.from_cache);
    assert_eq!(fixture.provider.interactive_passes(), (1, 1));
    assert_eq!(fixture.last_prompt(), (vec![(0.25, 0.75, 1.0)], false));
    // The fake selects the top half, at the size of the proxy.
    let mask = &answer.mask.as_ref().unwrap().mask;
    assert_eq!((mask.width(), mask.height()), (4, 4));
    assert!(mask.data()[..8].iter().all(|&value| value > 0.99));
    assert!(mask.data()[8..].iter().all(|&value| value < 0.01));
}

#[test]
fn clicks_refine_the_earlier_answer_and_background_clicks_alone_select_nothing() {
    let fixture = Fixture::new();
    let first = selected(fixture.select(select("a.arw", click(0.5, 0.25))));
    let previous = Arc::new(first.mask.as_ref().unwrap().low_res_mask.clone());
    let both = Some(Prompt {
        points: vec![
            PromptPoint::foreground(0.5, 0.25),
            PromptPoint::background(0.75, 0.5),
        ],
        previous: Some(previous),
    });
    selected(fixture.select(select("a.arw", both)));
    assert_eq!(
        fixture.last_prompt(),
        (vec![(0.5, 0.25, 1.0), (0.75, 0.5, 0.0)], true)
    );

    let away = Some(Prompt {
        points: vec![PromptPoint::background(0.5, 0.5)],
        previous: None,
    });
    let nothing = selected(fixture.select(select("a.arw", away)));
    let mask = &nothing.mask.as_ref().unwrap().mask;
    assert!(mask.data().iter().all(|&value| value < 0.01));
    assert_eq!(fixture.provider.interactive_passes(), (1, 3));
}

#[test]
fn encodings_are_kept_per_photo_and_model() {
    let fixture = Fixture::new();
    for photo in ["a.arw", "b.arw", "a.arw"] {
        selected(fixture.select(select(photo, None)));
    }
    assert_eq!(fixture.provider.interactive_passes().0, 2);

    // Another model file is another model: its encodings are its own.
    fixture.provider.model_byte.store(9, Ordering::SeqCst);
    fixture.service.models_changed();
    assert!(!selected(fixture.select(select("a.arw", None))).from_cache);
    assert_eq!(fixture.provider.interactive_passes().0, 3);
}

#[test]
fn a_click_during_the_encoding_supersedes_it_but_reuses_what_it_made() {
    let fixture = Fixture::new();
    fixture.gate();
    let preparing = fixture.service.select(select("a.arw", None));
    fixture.wait_for_pass();
    let clicked = fixture.service.select(select("a.arw", click(0.5, 0.5)));
    fixture.release.send(()).unwrap();
    let events = fixture.finished(2);
    let ends: Vec<_> = events
        .into_iter()
        .filter(|event| !matches!(event, MaskEvent::Progress { .. }))
        .collect();
    assert!(matches!(ends[0], MaskEvent::Cancelled { ticket } if ticket == preparing));
    let MaskEvent::Selected { ticket, result } = &ends[1] else {
        panic!("expected the click's answer, got {:?}", ends[1]);
    };
    assert_eq!(*ticket, clicked);
    assert!(result.from_cache && result.mask.is_some());
    assert_eq!(fixture.provider.interactive_passes(), (1, 1));
}

#[test]
fn the_chosen_interactive_model_is_loaded_and_a_missing_one_says_where_it_goes() {
    let fixture = Fixture::new();
    fixture.provider.missing.store(true, Ordering::SeqCst);
    assert_eq!(
        failed(fixture.select(select("a.arw", None))),
        MaskFailure::ModelMissing {
            kind: AiMaskKind::Object,
            path: "/models".to_owned(),
        }
    );
    // Installed later: no restart needed.
    fixture.provider.missing.store(false, Ordering::SeqCst);
    let chosen = |model: &str| SelectRequest {
        model: Some(model.to_owned()),
        ..select("a.arw", None)
    };
    selected(fixture.select(chosen("sam2-small")));
    let loads = fixture.provider.loads.load(Ordering::SeqCst);
    selected(fixture.select(chosen("sam2-small")));
    assert_eq!(
        fixture.provider.loads.load(Ordering::SeqCst),
        loads,
        "stays loaded"
    );
    selected(fixture.select(chosen("sam2-large")));
    assert_eq!(fixture.provider.loads.load(Ordering::SeqCst), loads + 1);
    assert_eq!(
        fixture
            .provider
            .interactive_selected
            .lock()
            .unwrap()
            .as_deref(),
        Some("sam2-large")
    );
}
