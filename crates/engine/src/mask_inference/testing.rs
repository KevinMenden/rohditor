//! A fake segmentation backend, shared by the tests of the service and of `OpenDocument`.
//!
//! The network reads a [`Control`]: tests make it fail, panic, wait on a gate or
//! find nothing, and count its passes. Its output is asymmetric (the top half of the square tile
//! selected, the bottom half not), so a mask that comes back flipped or transposed is noticed.
//!
//! The interactive model is faked the same way: its encoder counts its passes and waits on the
//! same gate, and its decoder records the clicks it was given and selects the top rows of the
//! proxy: half of them for one foreground click, one more per further foreground click and one
//! less per background click, so that every click changes the mask; nothing without a foreground
//! click.

#![allow(clippy::unwrap_used)]

use std::sync::atomic::{AtomicBool, AtomicU8, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, mpsc};
use std::time::Duration;

use rohditor_neural::{
    InteractiveSegmenter, MaskOutput, ModelId, NeuralError, Segmenter, SessionRunner, Tensor,
    TileRunner, TileTensor,
};

use super::{AiMaskKind, MaskModelProvider, SegmentationSpec, spec};

pub(crate) const TIMEOUT: Duration = Duration::from_secs(10);

/// What the fake network does, and what the test can see of it.
pub(crate) struct Control {
    pub(crate) calls: AtomicUsize,
    pub(crate) fail: AtomicBool,
    pub(crate) panic: AtomicBool,
    /// When set, a network pass reports on `started` and waits on `release`.
    pub(crate) gated: AtomicBool,
    /// The network finds nothing: every pixel is unselected.
    pub(crate) empty: AtomicBool,
    pub(crate) started: Mutex<mpsc::Sender<()>>,
    pub(crate) release: Mutex<mpsc::Receiver<()>>,
    /// Passes of the interactive model's encoder and decoder.
    pub(crate) encodes: AtomicUsize,
    pub(crate) decodes: AtomicUsize,
    /// The last decoder pass.
    pub(crate) last_prompt: Mutex<Option<SeenPrompt>>,
}

/// What a decoder pass was given: its clicks as `(x, y, label)` over the proxy, without SAM's
/// padding point, and whether it refined an earlier answer.
pub(crate) type SeenPrompt = (Vec<(f32, f32, f32)>, bool);

impl Control {
    /// Reports the pass and waits for the test, when the network is gated.
    fn wait_at_gate(&self) {
        if self.gated.load(Ordering::SeqCst) {
            self.started.lock().unwrap().send(()).unwrap();
            self.release.lock().unwrap().recv_timeout(TIMEOUT).unwrap();
        }
    }
}

struct FakeRunner(Arc<Control>);

impl TileRunner for FakeRunner {
    fn run_tile(&self, input: &TileTensor) -> Result<TileTensor, NeuralError> {
        let control = &self.0;
        control.calls.fetch_add(1, Ordering::SeqCst);
        control.wait_at_gate();
        assert!(!control.panic.load(Ordering::SeqCst), "the network blew up");
        if control.fail.load(Ordering::SeqCst) {
            return Err(NeuralError::Runtime {
                reason: "out of memory".to_owned(),
            });
        }
        let size = input.height();
        let selected = if control.empty.load(Ordering::SeqCst) {
            0.0
        } else {
            1.0
        };
        // Rows above the middle are selected, the others are not.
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
        "fake backend".to_owned()
    }
}

/// Side of the fake interactive model's square input.
const INTERACTIVE_INPUT: usize = 8;
/// Side of its low-resolution answer.
const INTERACTIVE_LOW_RES: usize = 4;

struct FakeEncoder(Arc<Control>);

impl SessionRunner for FakeEncoder {
    fn run(&self, _: &[(&str, &Tensor)]) -> Result<Vec<(String, Tensor)>, NeuralError> {
        self.0.encodes.fetch_add(1, Ordering::SeqCst);
        self.0.wait_at_gate();
        let feature = |name: &str, shape: Vec<usize>| {
            let values = vec![0.5; shape.iter().product()];
            (name.to_owned(), Tensor::new(shape, values).unwrap())
        };
        Ok(vec![
            feature("high_res_feats_0", vec![1, 2, 4, 4]),
            feature("high_res_feats_1", vec![1, 2, 2, 2]),
            feature("image_embed", vec![1, 2, 2, 2]),
        ])
    }
}

struct FakeDecoder(Arc<Control>);

impl SessionRunner for FakeDecoder {
    fn run(&self, inputs: &[(&str, &Tensor)]) -> Result<Vec<(String, Tensor)>, NeuralError> {
        let control = &self.0;
        control.decodes.fetch_add(1, Ordering::SeqCst);
        let input = |wanted: &str| {
            inputs
                .iter()
                .find(|(name, _)| *name == wanted)
                .map(|(_, tensor)| *tensor)
                .unwrap()
        };
        let (coords, labels) = (input("point_coords").data(), input("point_labels").data());
        // The last point is SAM's padding point.
        let clicks: Vec<_> = (0..labels.len() - 1)
            .map(|index| {
                let to_proxy = |value: f32| value / INTERACTIVE_INPUT as f32;
                let (x, y) = (coords[index * 2], coords[index * 2 + 1]);
                (to_proxy(x), to_proxy(y), labels[index])
            })
            .collect();
        let foreground = clicks.iter().filter(|click| click.2 == 1.0).count();
        let background = clicks.len() - foreground;
        let refined = input("has_mask_input").data()[0] == 1.0;
        *control.last_prompt.lock().unwrap() = Some((clicks, refined));
        let size = INTERACTIVE_INPUT;
        let rows = if foreground == 0 {
            0
        } else {
            (size / 2 + foreground - 1)
                .saturating_sub(background)
                .clamp(1, size)
        };
        let logits = (0..size * size)
            .map(|index| if index / size < rows { 10.0 } else { -10.0 })
            .collect();
        Ok(vec![
            (
                "masks".to_owned(),
                Tensor::new(vec![1, 1, size, size], logits).unwrap(),
            ),
            (
                "iou_predictions".to_owned(),
                Tensor::new(vec![1, 1], vec![0.9]).unwrap(),
            ),
        ])
    }
}

pub(crate) struct FakeProvider {
    pub(crate) control: Arc<Control>,
    pub(crate) loads: AtomicUsize,
    /// Byte the next model's hash is filled with: another file, another model.
    pub(crate) model_byte: AtomicU8,
    pub(crate) missing: AtomicBool,
    /// The id the interactive model was last loaded for.
    pub(crate) interactive_selected: Mutex<Option<String>>,
}

impl MaskModelProvider for FakeProvider {
    fn load(&self, kind: AiMaskKind) -> Result<Segmenter, NeuralError> {
        self.loads.fetch_add(1, Ordering::SeqCst);
        if self.missing.load(Ordering::SeqCst) {
            return Err(NeuralError::ModelMissing {
                path: "/models/model.onnx".to_owned(),
            });
        }
        let id = ModelId {
            contract_version: 1,
            sha256: [self.model_byte.load(Ordering::SeqCst); 32],
        };
        let spec = SegmentationSpec {
            input_size: 4,
            output: MaskOutput::Probability,
            ..spec(kind).unwrap()
        };
        Ok(Segmenter::new(
            Box::new(FakeRunner(Arc::clone(&self.control))),
            spec,
            id,
        ))
    }

    fn load_interactive(
        &self,
        selected: Option<&str>,
    ) -> Result<InteractiveSegmenter, NeuralError> {
        self.loads.fetch_add(1, Ordering::SeqCst);
        *self.interactive_selected.lock().unwrap() = selected.map(str::to_owned);
        if self.missing.load(Ordering::SeqCst) {
            return Err(NeuralError::ModelMissing {
                path: "/models".to_owned(),
            });
        }
        let id = ModelId {
            contract_version: 2,
            sha256: [self.model_byte.load(Ordering::SeqCst); 32],
        };
        InteractiveSegmenter::new(
            Box::new(FakeEncoder(Arc::clone(&self.control))),
            Box::new(FakeDecoder(Arc::clone(&self.control))),
            id,
        )
        .with_sizes(INTERACTIVE_INPUT, INTERACTIVE_LOW_RES)
    }
}

impl FakeProvider {
    /// A provider whose network is ungated, working and finds the top half.
    ///
    /// Returns the gate's test side too: `(started, release)`, used by tests that make a pass
    /// wait (see [`Control::gated`]).
    pub(crate) fn new() -> (Arc<Self>, mpsc::Receiver<()>, mpsc::Sender<()>) {
        let (started_sender, started) = mpsc::channel();
        let (release, release_receiver) = mpsc::channel();
        let provider = Arc::new(Self {
            control: Arc::new(Control {
                calls: AtomicUsize::new(0),
                fail: AtomicBool::new(false),
                panic: AtomicBool::new(false),
                gated: AtomicBool::new(false),
                empty: AtomicBool::new(false),
                started: Mutex::new(started_sender),
                release: Mutex::new(release_receiver),
                encodes: AtomicUsize::new(0),
                decodes: AtomicUsize::new(0),
                last_prompt: Mutex::new(None),
            }),
            loads: AtomicUsize::new(0),
            model_byte: AtomicU8::new(1),
            missing: AtomicBool::new(false),
            interactive_selected: Mutex::new(None),
        });
        (provider, started, release)
    }

    /// Network passes so far.
    pub(crate) fn passes(&self) -> usize {
        self.control.calls.load(Ordering::SeqCst)
    }

    /// Passes of the interactive model: `(encoder, decoder)`.
    pub(crate) fn interactive_passes(&self) -> (usize, usize) {
        let control = &self.control;
        (
            control.encodes.load(Ordering::SeqCst),
            control.decodes.load(Ordering::SeqCst),
        )
    }
}
