//! A fake segmentation backend, shared by the tests of the service and of `OpenDocument`.
//!
//! The network reads a [`Control`]: tests make it fail, panic, wait on a gate or
//! find nothing, and count its passes. Its output is asymmetric (the top half of the square tile
//! selected, the bottom half not), so a mask that comes back flipped or transposed is noticed.

#![allow(clippy::unwrap_used)]

use std::sync::atomic::{AtomicBool, AtomicU8, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, mpsc};
use std::time::Duration;

use rohditor_neural::{MaskOutput, ModelId, NeuralError, Segmenter, TileRunner, TileTensor};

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
}

struct FakeRunner(Arc<Control>);

impl TileRunner for FakeRunner {
    fn run_tile(&self, input: &TileTensor) -> Result<TileTensor, NeuralError> {
        let control = &self.0;
        control.calls.fetch_add(1, Ordering::SeqCst);
        if control.gated.load(Ordering::SeqCst) {
            control.started.lock().unwrap().send(()).unwrap();
            control
                .release
                .lock()
                .unwrap()
                .recv_timeout(TIMEOUT)
                .unwrap();
        }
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

pub(crate) struct FakeProvider {
    pub(crate) control: Arc<Control>,
    pub(crate) loads: AtomicUsize,
    /// Byte the next model's hash is filled with: another file, another model.
    pub(crate) model_byte: AtomicU8,
    pub(crate) missing: AtomicBool,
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
            ..spec(kind)
        };
        Ok(Segmenter::new(
            Box::new(FakeRunner(Arc::clone(&self.control))),
            spec,
            id,
        ))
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
            }),
            loads: AtomicUsize::new(0),
            model_byte: AtomicU8::new(1),
            missing: AtomicBool::new(false),
        });
        (provider, started, release)
    }

    /// Network passes so far.
    pub(crate) fn passes(&self) -> usize {
        self.control.calls.load(Ordering::SeqCst)
    }
}
