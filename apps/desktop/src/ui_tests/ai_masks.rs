//! The AI masks (subject, sky) of the Masks tool. The models are a fake network, so these run
//! without the exported weights; what a real model finds is checked by hand.

use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, mpsc};
use std::time::Duration;

use rohditor_edit::{AiMaskKind, MaskLayer, MaskShape};
use rohditor_engine::mask_inference::{MaskModelProvider, spec};
use rohditor_engine::open_document::{AiMaskFailure, AiMaskStatus};
use rohditor_neural::{
    MaskOutput, ModelId, NeuralError, SegmentationSpec, Segmenter, TileRunner, TileTensor,
};

use super::*;

/// A network that selects the top half of what it looks at, so a mask that comes back flipped
/// is noticed. It can also find nothing, or wait for the test.
struct Fake {
    passes: AtomicUsize,
    empty: AtomicBool,
    gated: AtomicBool,
    started: Mutex<mpsc::Sender<()>>,
    release: Mutex<mpsc::Receiver<()>>,
}

struct FakeRunner(Arc<Fake>);

impl TileRunner for FakeRunner {
    fn run_tile(&self, input: &TileTensor) -> Result<TileTensor, NeuralError> {
        let fake = &self.0;
        fake.passes.fetch_add(1, Ordering::SeqCst);
        if fake.gated.load(Ordering::SeqCst) {
            fake.started
                .lock()
                .expect("lock")
                .send(())
                .expect("test is listening");
            let _ = fake
                .release
                .lock()
                .expect("lock")
                .recv_timeout(Duration::from_secs(30));
        }
        let size = input.height();
        let selected = if fake.empty.load(Ordering::SeqCst) {
            0.0
        } else {
            1.0
        };
        let values = (0..size * size)
            .map(|index| {
                if index / size < size / 2 {
                    selected
                } else {
                    0.0
                }
            })
            .collect();
        TileTensor::new(1, size, size, values)
    }

    fn description(&self) -> String {
        "fake network".to_owned()
    }
}

/// The network as the provider of both models.
struct Models(Arc<Fake>);

impl MaskModelProvider for Models {
    fn load(&self, kind: AiMaskKind) -> Result<Segmenter, NeuralError> {
        let id = ModelId {
            contract_version: 1,
            sha256: [1; 32],
        };
        let spec = SegmentationSpec {
            input_size: 4,
            output: MaskOutput::Probability,
            ..spec(kind)
        };
        Ok(Segmenter::new(
            Box::new(FakeRunner(Arc::clone(&self.0))),
            spec,
            id,
        ))
    }
}

impl Fake {
    /// `(network, started, release)`: the test sides of the gate are for a gated pass.
    fn new() -> (Arc<Self>, mpsc::Receiver<()>, mpsc::Sender<()>) {
        let (started_sender, started) = mpsc::channel();
        let (release, release_receiver) = mpsc::channel();
        let fake = Arc::new(Self {
            passes: AtomicUsize::new(0),
            empty: AtomicBool::new(false),
            gated: AtomicBool::new(false),
            started: Mutex::new(started_sender),
            release: Mutex::new(release_receiver),
        });
        (fake, started, release)
    }

    fn passes(&self) -> usize {
        self.passes.load(Ordering::SeqCst)
    }
}

/// A photo opened in a window whose AI masks use `models`, or the missing ones without.
fn opened_with(
    name: &str,
    models: Option<Arc<dyn MaskModelProvider>>,
) -> Option<(Harness, PathBuf, PathBuf)> {
    let (first, second) = scratch_photos(name)?;
    let mut harness = Harness::start_with(WINDOW, device::engine_context, None, models);
    harness.open(first.clone());
    Some((harness, first, second))
}

fn layers(harness: &mut Harness) -> Vec<MaskLayer> {
    harness.with_session(|session, _| {
        let document = session.document().expect("a photo is open");
        document.edits.recipe().local.layers.clone()
    })
}

fn status(harness: &mut Harness) -> Option<AiMaskStatus> {
    harness.with_session(|session, _| session.ai_mask_status())
}

/// Wait until a layer exists, or the request ended without one.
fn wait_for_layers(harness: &mut Harness, count: usize) {
    harness.wait_until("the AI mask", |session| {
        let document = session.document().expect("a photo is open");
        document.edits.recipe().local.layers.len() == count && session.ai_mask_status().is_none()
    });
}

fn kind_of(layer: &MaskLayer) -> AiMaskKind {
    match &layer.components[0].shape {
        MaskShape::Raster(raster) => raster.source.expect("made by a model"),
        other => panic!("not a raster mask: {other:?}"),
    }
}

#[test]
#[ignore = "requires a wgpu adapter and ROHDITOR_RAW"]
fn subject_and_sky_become_layers_that_undo_and_survive_reopening() {
    let (fake, ..) = Fake::new();
    let Some((mut harness, first, second)) =
        opened_with("ai-masks", Some(Arc::new(Models(fake.clone()))))
    else {
        return;
    };
    harness.keys("m");
    harness.click("button:new-mask-subject");
    harness.find("ai-mask-status");
    harness.capture("ai-mask-running");
    wait_for_layers(&mut harness, 1);
    let made = layers(&mut harness);
    assert_eq!(kind_of(&made[0]), AiMaskKind::Subject);
    // The new layer is selected, and the status row is gone.
    let selected = harness.with_session(|session, _| {
        let masks = session.masks().expect("the Masks tool is active");
        (masks.selected_layer, masks.selected_component)
    });
    assert_eq!(selected, (Some(made[0].id), Some(0)));
    assert_eq!(harness.lookup("ai-mask-status"), None);

    // The mask selects the top half: darkening it changes the top and not the bottom.
    let shown = photo(&mut harness);
    let at = |x: f32, y: f32| shown.origin + point(shown.size.width * x, shown.size.height * y);
    harness.wait_until("the masked preview", settled);
    let before = harness.capture("ai-mask-subject");
    let start = harness.find("adjustment:local-Exposure").center();
    harness.press(start, 1);
    harness.drag_to(start - point(px(20.0), px(0.0)));
    harness.drag_to(start - point(px(60.0), px(0.0)));
    harness.release(start - point(px(60.0), px(0.0)));
    harness.wait_until("the darkened preview", settled);
    let after = harness.capture("ai-mask-darkened");
    let change = |x, y| brightness(&after, at(x, y)) - brightness(&before, at(x, y));
    assert!(change(0.5, 0.25) < -5.0, "{}", change(0.5, 0.25));
    assert!(change(0.5, 0.75).abs() < 1.0, "{}", change(0.5, 0.75));
    let edited = layers(&mut harness);

    // Undo takes the slider, then the layer, in one step each; redo needs no new pass.
    let passes = fake.passes();
    harness.keys("secondary-z");
    harness.keys("secondary-z");
    assert!(layers(&mut harness).is_empty());
    harness.keys("secondary-shift-z secondary-shift-z");
    assert_eq!(layers(&mut harness), edited);
    assert_eq!(fake.passes(), passes);

    harness.click("button:new-mask-sky");
    wait_for_layers(&mut harness, 2);
    let both = layers(&mut harness);
    assert_eq!(kind_of(&both[1]), AiMaskKind::Sky);

    // Saved with the photo: reopening runs no model.
    let passes = fake.passes();
    harness.open(second);
    harness.open(first);
    assert_eq!(layers(&mut harness), both);
    assert_eq!(status(&mut harness), None);
    assert_eq!(fake.passes(), passes);
}

#[test]
#[ignore = "requires a wgpu adapter and ROHDITOR_RAW"]
fn a_missing_model_says_where_it_is_expected() {
    let Some((mut harness, ..)) = opened_with("ai-masks-missing", None) else {
        return;
    };
    harness.keys("m");
    harness.click("button:new-mask-sky");
    harness.wait_until("the failure", |session| {
        matches!(
            session.ai_mask_status(),
            Some(AiMaskStatus::Failed {
                reason: AiMaskFailure::ModelMissing { .. },
                ..
            })
        )
    });
    harness.find("ai-mask-status");
    harness.capture("ai-mask-missing");
    assert!(layers(&mut harness).is_empty());

    // Trying again fails the same way, and dismissing closes the row.
    harness.click("button:ai-mask-retry");
    harness.wait_until("the second failure", |session| {
        matches!(session.ai_mask_status(), Some(AiMaskStatus::Failed { .. }))
    });
    harness.click("button:ai-mask-dismiss");
    assert_eq!(status(&mut harness), None);
    assert_eq!(harness.lookup("ai-mask-status"), None);
}

#[test]
#[ignore = "requires a wgpu adapter and ROHDITOR_RAW"]
fn nothing_found_adds_no_layer() {
    let (fake, ..) = Fake::new();
    fake.empty.store(true, Ordering::SeqCst);
    let Some((mut harness, ..)) = opened_with("ai-masks-empty", Some(Arc::new(Models(fake))))
    else {
        return;
    };
    harness.keys("m");
    harness.click("button:new-mask-subject");
    harness.wait_until("the answer", |session| {
        session.ai_mask_status() == Some(AiMaskStatus::NotFound(AiMaskKind::Subject))
    });
    harness.find("ai-mask-status");
    harness.capture("ai-mask-not-found");
    assert!(layers(&mut harness).is_empty());
}

#[test]
#[ignore = "requires a wgpu adapter and ROHDITOR_RAW"]
fn a_running_detection_is_cancelled() {
    let (fake, started, release) = Fake::new();
    fake.gated.store(true, Ordering::SeqCst);
    let Some((mut harness, ..)) =
        opened_with("ai-masks-cancel", Some(Arc::new(Models(fake.clone()))))
    else {
        return;
    };
    harness.keys("m");
    harness.click("button:new-mask-subject");
    harness.wait_until("the model to run", |_| {
        started.recv_timeout(Duration::from_millis(1)).is_ok()
    });
    harness.capture("ai-mask-finding");
    harness.click("button:ai-mask-cancel");
    assert_eq!(status(&mut harness), None);
    // Let the pass end: its answer is not wanted.
    fake.gated.store(false, Ordering::SeqCst);
    let _ = release.send(());
    harness.wait_until("the service to settle", |_| true);
    assert_eq!(status(&mut harness), None);
    assert!(layers(&mut harness).is_empty());
}
