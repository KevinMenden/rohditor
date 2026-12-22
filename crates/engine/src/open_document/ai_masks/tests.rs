#![allow(clippy::unwrap_used)]
use std::path::PathBuf;
use std::sync::atomic::Ordering;
use std::time::{Duration, Instant};

use rohditor_core::{CancellationToken, default_recipe, render_mask_proxy};
use rohditor_edit::{EditRecipe, LocalSettings, MaskComponent, MaskLayer, MaskMode, RasterMask};
use rohditor_image::{LinearRgbImage, LinearRgbSpace, Orientation};

use super::*;
use crate::coordinator::{WorkerEvent, fake_frame};
use crate::mask_inference::testing::{FakeProvider, TIMEOUT};
use crate::mask_inference::{MaskServiceLimits, MaskTicket};

/// A document, a fake mask backend behind a real service, and a Masks tool.
struct Harness {
    document: OpenDocument,
    service: MaskService,
    provider: Arc<FakeProvider>,
    /// Test side of the network's gate.
    started: std::sync::mpsc::Receiver<()>,
    release: std::sync::mpsc::Sender<()>,
    tool: MaskToolSession,
}

impl Harness {
    fn new() -> Self {
        Self::with_recipe(default_recipe(None))
    }

    fn with_recipe(recipe: EditRecipe) -> Self {
        let (provider, started, release) = FakeProvider::new();
        let service = MaskService::start(
            provider.clone(),
            MaskServiceLimits::default(),
            crate::wake::noop(),
        )
        .unwrap();
        let mut document = OpenDocument::opening(7, PathBuf::from("photo.arw"), recipe, None);
        document.raw_ready(Arc::new(fake_frame()));
        Self {
            document,
            service,
            provider,
            started,
            release,
            tool: MaskToolSession::default(),
        }
    }

    fn status(&self) -> Option<AiMaskStatus> {
        self.document.ai_mask_status()
    }

    fn layers(&self) -> usize {
        self.document.edits.recipe().local.layers.len()
    }

    fn gate(&self) {
        self.provider.control.gated.store(true, Ordering::SeqCst);
    }

    fn wait_for_pass(&self) {
        self.started.recv_timeout(TIMEOUT).expect("a network pass");
    }

    /// Hands the proxy of the request in progress to the document, as the worker would.
    fn give_proxy(&mut self) {
        let AiMaskState::Proxy { ticket, .. } = self.document.ai_mask else {
            panic!("no proxy is awaited");
        };
        self.document
            .ai_mask_proxy_ready(ticket, sideways_proxy(), &self.service);
    }

    /// Hands the document service events until one ends the request, as the frontend does.
    /// Returns whether the recipe changed.
    fn run_inference(&mut self) -> bool {
        let deadline = Instant::now() + TIMEOUT;
        let mut changed = false;
        while matches!(self.document.ai_mask, AiMaskState::Inference { .. }) {
            assert!(Instant::now() < deadline, "the service never answered");
            for event in self.service.try_events() {
                changed |= self.document.ai_mask_event(event, Some(&mut self.tool));
            }
            std::thread::sleep(Duration::from_millis(2));
        }
        changed
    }

    /// Starts a request without a worker: the proxy is made by the test.
    fn request(&mut self, kind: AiMaskKind, target: AiMaskTarget) {
        assert!(self.document.begin_ai_mask(kind, target).is_some());
        self.give_proxy();
    }
}

/// The proxy of an 8x4 frame stored sideways: 4 wide, 8 tall when upright. The fake network
/// selects the top half of what it sees, which is the left half of the developed frame.
fn sideways_proxy() -> Arc<MaskProxy> {
    let image = LinearRgbImage::new(
        8,
        4,
        8 * 3,
        LinearRgbSpace::Rec2020D65,
        vec![0.2; 8 * 4 * 3],
    )
    .unwrap();
    let proxy = render_mask_proxy(
        &image,
        Orientation::Rotate90,
        1024,
        &CancellationToken::new(),
    );
    Arc::new(proxy.unwrap())
}

fn raster_of(recipe: &EditRecipe, layer: u32) -> RasterMask {
    match &recipe.local.layer(layer).unwrap().components[0].shape {
        MaskShape::Raster(raster) => raster.clone(),
        other => panic!("expected a raster, got {other:?}"),
    }
}

fn some_raster(kind: AiMaskKind) -> RasterMask {
    RasterMask::new(2, 2, vec![0, 255, 255, 255])
        .unwrap()
        .with_source(kind)
}

fn recipe_with_rasters(count: usize) -> EditRecipe {
    let mut recipe = EditRecipe::default();
    for id in 0..count as u32 {
        recipe.local.layers.push(MaskLayer {
            refine: Default::default(),
            id,
            name: format!("Raster {id}"),
            enabled: true,
            opacity: 1.0,
            components: vec![MaskComponent {
                mode: MaskMode::Add,
                invert: false,
                shape: MaskShape::Raster(some_raster(AiMaskKind::Subject)),
            }],
            settings: LocalSettings::default(),
        });
    }
    recipe
}

#[test]
fn a_subject_becomes_one_selected_layer_and_one_undo_step() {
    let mut harness = Harness::new();
    harness.request(AiMaskKind::Subject, AiMaskTarget::NewLayer);
    assert_eq!(
        harness.status(),
        Some(AiMaskStatus::LoadingModel(AiMaskKind::Subject))
    );
    assert!(!harness.document.edits.can_undo(), "nothing is added yet");

    assert!(harness.run_inference(), "the recipe changed");
    assert_eq!(harness.status(), None);
    assert_eq!(harness.layers(), 1);
    let layer = &harness.document.edits.recipe().local.layers[0];
    assert_eq!(layer.name, "Subject");
    assert_eq!(harness.tool.selected_layer, Some(layer.id));
    let id = layer.id;

    // The map is the proxy's upright answer, back in developed (sideways) orientation: the
    // top half of the proxy is the left half of the frame.
    let raster = raster_of(harness.document.edits.recipe(), id);
    assert_eq!((raster.width, raster.height), (8, 4));
    assert_eq!(raster.source, Some(AiMaskKind::Subject));
    for row in raster.alpha.chunks(8) {
        assert_eq!((row[0], row[7]), (255, 0), "{row:?}");
    }

    // One undo removes it all, redo brings back the same map, and no model runs for either.
    let passes = harness.provider.passes();
    assert!(harness.document.edits.undo());
    assert_eq!(harness.layers(), 0);
    assert!(!harness.document.edits.can_undo(), "it was a single step");
    assert!(harness.document.edits.redo());
    assert_eq!(raster_of(harness.document.edits.recipe(), id), raster);
    assert_eq!(harness.provider.passes(), passes);
}

#[test]
fn the_whole_chain_runs_through_the_real_worker() {
    let mut harness = Harness::new();
    let coordinator = RenderCoordinator::new(crate::wake::noop()).unwrap();
    harness.document.request_ai_mask(
        &coordinator,
        AiMaskKind::Sky,
        AiMaskTarget::NewLayer,
        PreviewOptions::default(),
    );
    assert_eq!(
        harness.status(),
        Some(AiMaskStatus::Preparing(AiMaskKind::Sky))
    );

    let deadline = Instant::now() + TIMEOUT;
    while harness.status().is_some() {
        assert!(Instant::now() < deadline, "stuck at {:?}", harness.status());
        for event in coordinator.try_events() {
            match event {
                WorkerEvent::MaskProxyReady { ticket, proxy } => {
                    harness
                        .document
                        .ai_mask_proxy_ready(ticket, proxy, &harness.service);
                }
                WorkerEvent::MaskProxyFailed { message, .. } => panic!("{message}"),
                _ => {}
            }
        }
        for event in harness.service.try_events() {
            harness
                .document
                .ai_mask_event(event, Some(&mut harness.tool));
        }
        std::thread::sleep(Duration::from_millis(2));
    }
    assert_eq!(harness.layers(), 1);
    assert_eq!(harness.document.edits.recipe().local.layers[0].name, "Sky");
    assert_eq!(harness.provider.passes(), 1);
}

#[test]
fn the_map_survives_the_sidecar_and_opening_it_runs_no_model() {
    let mut harness = Harness::new();
    harness.request(AiMaskKind::Sky, AiMaskTarget::NewLayer);
    harness.run_inference();
    let saved = harness.document.edits.recipe().clone();

    let directory = std::env::temp_dir().join(format!("rohditor-ai-mask-{}", std::process::id()));
    std::fs::create_dir_all(&directory).unwrap();
    let source = directory.join("photo.arw");
    let id = rohditor_catalog::PhotoId::original(&source);
    crate::persistence::save_recipe(&id, &saved).unwrap();
    let loaded = crate::persistence::load_recipe(&id).unwrap().unwrap();
    drop(std::fs::remove_dir_all(&directory));
    assert_eq!(loaded, saved);
    let id = loaded.local.layers[0].id;
    assert_eq!(raster_of(&loaded, id).source, Some(AiMaskKind::Sky));

    // A document opened on that recipe has its mask and never asks the service for anything.
    let mut reopened = Harness::with_recipe(loaded);
    assert!(!reopened.document.sync_ai_mask(Some(&mut reopened.tool)));
    assert_eq!(reopened.status(), None);
    assert_eq!(reopened.layers(), 1);
    assert_eq!(reopened.provider.loads.load(Ordering::SeqCst), 0);
    assert_eq!(reopened.provider.passes(), 0);
    assert_eq!(reopened.service.try_events().count(), 0);
}

#[test]
fn answers_to_other_requests_are_ignored() {
    let mut harness = Harness::new();
    assert!(
        harness
            .document
            .begin_ai_mask(AiMaskKind::Subject, AiMaskTarget::NewLayer)
            .is_some()
    );

    // A proxy for another ticket does not start the model.
    let mut stale = harness.document.ticket();
    stale.sequence += 1;
    harness
        .document
        .ai_mask_proxy_ready(stale, sideways_proxy(), &harness.service);
    assert_eq!(
        harness.status(),
        Some(AiMaskStatus::Preparing(AiMaskKind::Subject))
    );
    harness
        .document
        .ai_mask_proxy_failed(stale, "late".to_owned());
    assert_eq!(
        harness.status(),
        Some(AiMaskStatus::Preparing(AiMaskKind::Subject))
    );

    // Edits made while the proxy is prepared do not stale it.
    let mut edited = harness.document.edits.recipe().clone();
    edited.light.exposure_ev = 0.5;
    assert!(harness.document.edits.set_discrete(edited));

    // Someone else's mask is answered before ours starts; its events are not ours.
    let other = harness.service.request(MaskRequest {
        photo: PathBuf::from("other.arw"),
        kind: AiMaskKind::Sky,
        proxy: Arc::clone(&sideways_proxy().image),
    });
    let mut foreign = Vec::new();
    let deadline = Instant::now() + TIMEOUT;
    while !foreign
        .iter()
        .any(|event| matches!(event, MaskEvent::Ready { .. }))
    {
        assert!(Instant::now() < deadline);
        foreign.extend(harness.service.try_events());
        std::thread::sleep(Duration::from_millis(2));
    }
    harness.give_proxy();
    assert_ne!(other, ticket_of(&harness.document));
    for event in foreign {
        assert!(
            !harness
                .document
                .ai_mask_event(event, Some(&mut harness.tool))
        );
    }
    assert!(matches!(
        harness.status(),
        Some(AiMaskStatus::LoadingModel(_))
    ));
    assert_eq!(harness.layers(), 0);
}

/// The ticket of the model run the document waits for.
fn ticket_of(document: &OpenDocument) -> MaskTicket {
    match &document.ai_mask {
        AiMaskState::Inference { ticket, .. } => *ticket,
        _ => panic!("no model is running"),
    }
}

#[test]
fn a_newer_request_supersedes_the_older_one() {
    let mut harness = Harness::new();
    harness.gate();
    harness.request(AiMaskKind::Subject, AiMaskTarget::NewLayer);
    harness.wait_for_pass();
    let first = ticket_of(&harness.document);

    harness.request(AiMaskKind::Sky, AiMaskTarget::NewLayer);
    let second = ticket_of(&harness.document);
    assert_ne!(first, second);
    harness.release.send(()).unwrap();
    harness.release.send(()).unwrap();
    assert!(harness.run_inference());

    // Only the newer mask arrived; the older one's Cancelled did nothing.
    assert_eq!(harness.layers(), 1);
    assert_eq!(harness.document.edits.recipe().local.layers[0].name, "Sky");
}

#[test]
fn cancelling_stops_the_model_and_nothing_is_added() {
    let mut harness = Harness::new();
    harness.gate();
    harness.request(AiMaskKind::Subject, AiMaskTarget::NewLayer);
    harness.wait_for_pass();
    harness.document.cancel_ai_mask(&harness.service);
    assert_eq!(harness.status(), None);
    harness.release.send(()).unwrap();

    // The service still answers the cancelled job; the document has moved on.
    let deadline = Instant::now() + TIMEOUT;
    let mut answered = false;
    while !answered {
        assert!(Instant::now() < deadline);
        for event in harness.service.try_events() {
            answered |= !matches!(event, MaskEvent::Progress { .. });
            assert!(
                !harness
                    .document
                    .ai_mask_event(event, Some(&mut harness.tool))
            );
        }
        std::thread::sleep(Duration::from_millis(2));
    }
    assert_eq!(harness.layers(), 0);
    assert_eq!(harness.status(), None);

    // A proxy that was awaited when cancelling is dropped too.
    assert!(
        harness
            .document
            .begin_ai_mask(AiMaskKind::Sky, AiMaskTarget::NewLayer)
            .is_some()
    );
    let ticket = harness.document.ticket();
    harness.document.cancel_ai_mask(&harness.service);
    harness
        .document
        .ai_mask_proxy_ready(ticket, sideways_proxy(), &harness.service);
    assert_eq!(harness.status(), None);
}

#[test]
fn a_missing_model_names_where_it_is_expected_and_other_failures_say_why() {
    let mut harness = Harness::new();
    harness.provider.missing.store(true, Ordering::SeqCst);
    harness.request(AiMaskKind::Sky, AiMaskTarget::NewLayer);
    assert!(!harness.run_inference());
    assert_eq!(
        harness.status(),
        Some(AiMaskStatus::Failed {
            kind: AiMaskKind::Sky,
            target: AiMaskTarget::NewLayer,
            reason: AiMaskFailure::ModelMissing {
                path: "/models/model.onnx".to_owned()
            },
        })
    );

    // Try again works once the model is installed, and the message goes away on its own.
    harness.provider.missing.store(false, Ordering::SeqCst);
    harness.request(AiMaskKind::Sky, AiMaskTarget::NewLayer);
    assert!(harness.run_inference());
    assert_eq!(harness.status(), None);

    harness.provider.control.fail.store(true, Ordering::SeqCst);
    harness.request(AiMaskKind::Subject, AiMaskTarget::NewLayer);
    harness.run_inference();
    let Some(AiMaskStatus::Failed {
        reason: AiMaskFailure::Other(reason),
        ..
    }) = harness.status()
    else {
        panic!("expected a failure, got {:?}", harness.status());
    };
    assert!(reason.contains("out of memory"), "{reason}");
    harness.document.dismiss_ai_mask_status();
    assert_eq!(harness.status(), None);
}

#[test]
fn a_model_that_finds_nothing_adds_no_layer() {
    let mut harness = Harness::new();
    harness.provider.control.empty.store(true, Ordering::SeqCst);
    harness.request(AiMaskKind::Subject, AiMaskTarget::NewLayer);
    assert!(!harness.run_inference());
    assert_eq!(
        harness.status(),
        Some(AiMaskStatus::NotFound(AiMaskKind::Subject))
    );
    assert_eq!(harness.layers(), 0);
    assert!(!harness.document.edits.can_undo());
    harness.document.dismiss_ai_mask_status();
    assert_eq!(harness.status(), None);
}

#[test]
fn a_mask_that_arrives_during_a_slider_drag_waits_for_the_drag_to_end() {
    let mut harness = Harness::new();
    harness.document.edits.begin_gesture();
    let mut dragged = harness.document.edits.recipe().clone();
    dragged.light.exposure_ev = 0.8;
    assert!(harness.document.edits.set_during_gesture(dragged));

    harness.request(AiMaskKind::Subject, AiMaskTarget::NewLayer);
    assert!(!harness.run_inference(), "installing would end the drag");
    assert_eq!(harness.layers(), 0);
    assert_eq!(
        harness.status(),
        Some(AiMaskStatus::Finding(AiMaskKind::Subject))
    );
    assert!(!harness.document.sync_ai_mask(Some(&mut harness.tool)));

    harness.document.edits.finish_gesture();
    assert!(harness.document.sync_ai_mask(Some(&mut harness.tool)));
    assert_eq!(harness.layers(), 1);
    assert_eq!(harness.status(), None);

    // The drag and the mask are two steps, the mask the later one.
    assert!(harness.document.edits.undo());
    assert_eq!(harness.layers(), 0);
    assert_eq!(harness.document.edits.recipe().light.exposure_ev, 0.8);
    assert!(harness.document.edits.undo());
    assert_eq!(harness.document.edits.recipe().light.exposure_ev, 0.0);
}

#[test]
fn a_full_recipe_is_reported_before_any_model_runs() {
    let mut harness = Harness::with_recipe(recipe_with_rasters(rohditor_edit::MAX_RASTER_MASKS));
    assert!(
        harness
            .document
            .begin_ai_mask(AiMaskKind::Sky, AiMaskTarget::NewLayer)
            .is_none()
    );
    assert_eq!(
        harness.status(),
        Some(AiMaskStatus::Failed {
            kind: AiMaskKind::Sky,
            target: AiMaskTarget::NewLayer,
            reason: AiMaskFailure::Limit(MaskLimit::RasterMasks),
        })
    );
    assert_eq!(harness.provider.loads.load(Ordering::SeqCst), 0);

    // Detecting an existing mask again needs no room.
    assert!(
        harness
            .document
            .begin_ai_mask(
                AiMaskKind::Subject,
                AiMaskTarget::Replace {
                    layer: 0,
                    component: 0
                }
            )
            .is_some()
    );
}

#[test]
fn detecting_again_replaces_the_map_and_keeps_the_layers_settings() {
    let mut recipe = recipe_with_rasters(1);
    recipe.local.layers[0].settings.exposure_ev = 0.6;
    recipe.local.layers[0].name = "My subject".to_owned();
    let mut harness = Harness::with_recipe(recipe);
    let old = raster_of(harness.document.edits.recipe(), 0);

    harness.request(
        AiMaskKind::Subject,
        AiMaskTarget::Replace {
            layer: 0,
            component: 0,
        },
    );
    assert!(harness.run_inference());
    let recipe = harness.document.edits.recipe();
    assert_eq!(harness.layers(), 1);
    assert_eq!(recipe.local.layers[0].name, "My subject");
    assert_eq!(recipe.local.layers[0].settings.exposure_ev, 0.6);
    assert_ne!(raster_of(recipe, 0), old);
    assert!(harness.document.edits.undo());
    assert_eq!(raster_of(harness.document.edits.recipe(), 0), old);
}

#[test]
fn a_replaced_mask_that_was_deleted_meanwhile_drops_the_result_with_a_notice() {
    let mut harness = Harness::with_recipe(recipe_with_rasters(1));
    harness.request(
        AiMaskKind::Subject,
        AiMaskTarget::Replace {
            layer: 0,
            component: 0,
        },
    );
    assert!(harness.document.edits.set_discrete(EditRecipe::default()));
    let revision = harness.document.edits.revision();

    assert!(!harness.run_inference());
    assert_eq!(harness.layers(), 0);
    assert_eq!(harness.document.edits.revision(), revision);
    assert_eq!(harness.status(), None);
    assert!(harness.document.notice.is_some());

    // And one that is gone before the request is refused at once.
    assert!(
        harness
            .document
            .begin_ai_mask(
                AiMaskKind::Subject,
                AiMaskTarget::Replace {
                    layer: 0,
                    component: 0
                }
            )
            .is_none()
    );
}

#[test]
fn a_request_before_the_photo_is_decoded_fails_cleanly() {
    let mut document =
        OpenDocument::opening(1, PathBuf::from("photo.arw"), default_recipe(None), None);
    let coordinator = RenderCoordinator::new(crate::wake::noop()).unwrap();
    document.request_ai_mask(
        &coordinator,
        AiMaskKind::Sky,
        AiMaskTarget::NewLayer,
        PreviewOptions::default(),
    );
    assert!(matches!(
        document.ai_mask_status(),
        Some(AiMaskStatus::Failed {
            reason: AiMaskFailure::Other(_),
            ..
        })
    ));
}
