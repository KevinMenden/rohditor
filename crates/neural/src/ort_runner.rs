//! ONNX Runtime on the GPU (WebGPU) or the CPU.
//!
//! The GPU path is ONNX Runtime's WebGPU execution provider, which runs on
//! Dawn and therefore on Vulkan (Linux), Metal (macOS) or Direct3D 12
//! (Windows): no ROCm/CUDA and no shaders of our own. Dawn's shared library
//! (`WEBGPU_LIBRARY`: `libwebgpu_dawn.so`, `libwebgpu_dawn.dylib` or
//! `webgpu_dawn.dll`) is linked at load time and copied next to the binaries
//! at build time. Linux and macOS find it through the rpath in
//! `.cargo/config.toml`; Windows looks next to the `.exe`, where Dawn also
//! finds `dxcompiler.dll`. A missing library stops the binary from starting;
//! a library that loads but finds no usable GPU falls back to the CPU.
//!
//! Tiles run one after another with deterministic compute, so a given machine
//! and backend always produce the same output. The GPU and CPU differ by
//! float rounding (about one 8-bit level in rare pixels), and neither is
//! guaranteed bit-identical across devices.

use std::fmt;
use std::sync::{Mutex, OnceLock};

use ort::environment::Environment;
use ort::session::Session;
use ort::session::builder::{GraphOptimizationLevel, SessionBuilder};
use ort::value::TensorRef;

use crate::NeuralError;
use crate::model::ModelFile;
use crate::runner::{TileRunner, TileTensor};

/// Dawn's shared library on this platform, which the WebGPU provider needs.
#[cfg(target_os = "linux")]
const WEBGPU_LIBRARY: &str = "libwebgpu_dawn.so";
/// Dawn's shared library on this platform, which the WebGPU provider needs.
#[cfg(target_os = "macos")]
const WEBGPU_LIBRARY: &str = "libwebgpu_dawn.dylib";
/// Dawn's shared library on this platform, which the WebGPU provider needs.
#[cfg(target_os = "windows")]
const WEBGPU_LIBRARY: &str = "webgpu_dawn.dll";
#[cfg(not(any(target_os = "linux", target_os = "macos", target_os = "windows")))]
compile_error!("ONNX Runtime's WebGPU provider is only supported on Linux, macOS and Windows");

/// Where inference runs.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Backend {
    /// ONNX Runtime's WebGPU provider: Dawn on Vulkan (Linux), Metal (macOS)
    /// or Direct3D 12 (Windows).
    Gpu,
    /// ONNX Runtime's CPU provider, one intra-op thread per core.
    Cpu,
}

impl fmt::Display for Backend {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Gpu => "GPU (WebGPU)",
            Self::Cpu => "CPU",
        })
    }
}

pub struct OrtRunner {
    // `Session::run` needs `&mut`; tiles are sequential, so a lock is free.
    session: Mutex<Session>,
    backend: Backend,
    /// Which of the model's outputs is returned.
    output_index: usize,
}

impl OrtRunner {
    /// A session on exactly `backend`; fails if it is unavailable. The model
    /// must have one input and one output.
    pub fn new(model: &ModelFile, backend: Backend) -> Result<Self, NeuralError> {
        Self::open(model, backend, None)
    }

    /// Like [`Self::new`] for a model with several outputs, returning output
    /// `output_index` (segmentation models also export auxiliary maps).
    pub fn new_with_output(
        model: &ModelFile,
        backend: Backend,
        output_index: usize,
    ) -> Result<Self, NeuralError> {
        Self::open(model, backend, Some(output_index))
    }

    fn open(
        model: &ModelFile,
        backend: Backend,
        output_index: Option<usize>,
    ) -> Result<Self, NeuralError> {
        let mut builder = base_builder()?;
        if backend == Backend::Gpu {
            builder = builder
                .with_execution_providers([ort::ep::WebGPU::default().build().error_on_failure()])
                .map_err(runtime)?;
        }
        let session = builder.commit_from_memory(model.bytes()).map_err(runtime)?;
        let outputs = session.outputs().len();
        let valid = session.inputs().len() == 1
            && match output_index {
                None => outputs == 1,
                Some(index) => index < outputs,
            };
        if !valid {
            return Err(NeuralError::Runtime {
                reason: format!(
                    "the model has {} inputs and {outputs} outputs, expected one input and {}",
                    session.inputs().len(),
                    output_index.map_or_else(
                        || "one output".to_owned(),
                        |index| format!("an output {index}")
                    )
                ),
            });
        }
        Ok(Self {
            session: Mutex::new(session),
            backend,
            output_index: output_index.unwrap_or(0),
        })
    }

    /// The GPU if it works, otherwise the CPU.
    pub fn preferring_gpu(model: &ModelFile) -> Result<Self, NeuralError> {
        Self::preferring(model, None)
    }

    /// [`Self::preferring_gpu`] for a model with several outputs.
    pub fn preferring_gpu_with_output(
        model: &ModelFile,
        output_index: usize,
    ) -> Result<Self, NeuralError> {
        Self::preferring(model, Some(output_index))
    }

    fn preferring(model: &ModelFile, output_index: Option<usize>) -> Result<Self, NeuralError> {
        Self::open(model, Backend::Gpu, output_index).or_else(|error| {
            tracing::warn!(
                %error,
                library = WEBGPU_LIBRARY,
                "the WebGPU provider is unavailable; neural inference falls back to the CPU"
            );
            Self::open(model, Backend::Cpu, output_index)
        })
    }

    #[must_use]
    pub const fn backend(&self) -> Backend {
        self.backend
    }
}

fn base_builder() -> Result<SessionBuilder, NeuralError> {
    let threads = std::thread::available_parallelism().map_or(1, usize::from);
    Session::builder(environment()?)
        .map_err(runtime)?
        .with_optimization_level(GraphOptimizationLevel::Level3)
        .map_err(runtime)?
        .with_intra_threads(threads)
        .map_err(runtime)?
        .with_inter_threads(1)
        .map_err(runtime)?
        .with_deterministic_compute(true)
        .map_err(runtime)
}

impl TileRunner for OrtRunner {
    fn run_tile(&self, input: &TileTensor) -> Result<TileTensor, NeuralError> {
        let tensor = TensorRef::from_array_view((input.shape(), input.data())).map_err(runtime)?;
        let mut session = self.session.lock().map_err(|_| NeuralError::Runtime {
            reason: "the inference session was poisoned by an earlier panic".to_owned(),
        })?;
        let outputs = session.run(ort::inputs![tensor]).map_err(runtime)?;
        let (shape, data) = outputs[self.output_index]
            .try_extract_tensor::<f32>()
            .map_err(runtime)?;
        let dims: Vec<usize> = shape
            .iter()
            .map(|&d| usize::try_from(d).unwrap_or(0))
            .collect();
        match dims[..] {
            [1, channels, height, width] => TileTensor::new(channels, height, width, data.to_vec()),
            _ => Err(NeuralError::UnexpectedOutputShape {
                expected: [3, 2 * input.height(), 2 * input.width()],
                actual: dims,
            }),
        }
    }

    fn description(&self) -> String {
        self.backend.to_string()
    }
}

/// ONNX Runtime keeps one environment per process; it is created on first use.
fn environment() -> Result<&'static Environment, NeuralError> {
    static ENVIRONMENT: OnceLock<Result<Environment, String>> = OnceLock::new();
    ENVIRONMENT
        .get_or_init(|| {
            ort::init()
                .with_name("rohditor")
                .build()
                .map_err(|error| error.to_string())
        })
        .as_ref()
        .map_err(|reason| NeuralError::Runtime {
            reason: reason.clone(),
        })
}

fn runtime(error: impl std::fmt::Display) -> NeuralError {
    NeuralError::Runtime {
        reason: error.to_string(),
    }
}
