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

use std::borrow::Cow;
use std::fmt;
use std::path::Path;
use std::sync::{Mutex, OnceLock};

use ort::environment::Environment;
use ort::session::builder::{GraphOptimizationLevel, SessionBuilder};
use ort::session::{Session, SessionInputValue};
use ort::value::TensorRef;

use crate::NeuralError;
use crate::model::ModelFile;
use crate::runner::{SessionRunner, Tensor, TileRunner, TileTensor};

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

#[derive(Clone, Copy)]
enum ModelSource<'a> {
    Bytes(&'a [u8]),
    File(&'a Path),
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
        Self::open(ModelSource::Bytes(model.bytes()), backend, None)
    }

    /// Like [`Self::new`] for a model with several outputs, returning output
    /// `output_index` (segmentation models also export auxiliary maps).
    pub fn new_with_output(
        model: &ModelFile,
        backend: Backend,
        output_index: usize,
    ) -> Result<Self, NeuralError> {
        Self::open(
            ModelSource::Bytes(model.bytes()),
            backend,
            Some(output_index),
        )
    }

    /// A session loaded directly from `path` on disk without buffering the
    /// entire file in memory first.
    pub fn from_file(path: &Path, backend: Backend) -> Result<Self, NeuralError> {
        Self::open(ModelSource::File(path), backend, None)
    }

    /// Like [`Self::from_file`] for a model with several outputs.
    pub fn from_file_with_output(
        path: &Path,
        backend: Backend,
        output_index: usize,
    ) -> Result<Self, NeuralError> {
        Self::open(ModelSource::File(path), backend, Some(output_index))
    }

    fn open(
        source: ModelSource<'_>,
        backend: Backend,
        output_index: Option<usize>,
    ) -> Result<Self, NeuralError> {
        let session = open_session(source, backend)?;
        Self::from_session(session, backend, output_index)
    }

    fn from_session(
        session: Session,
        backend: Backend,
        output_index: Option<usize>,
    ) -> Result<Self, NeuralError> {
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
        Self::preferring(ModelSource::Bytes(model.bytes()), None)
    }

    /// [`Self::preferring_gpu`] for a model with several outputs.
    pub fn preferring_gpu_with_output(
        model: &ModelFile,
        output_index: usize,
    ) -> Result<Self, NeuralError> {
        Self::preferring(ModelSource::Bytes(model.bytes()), Some(output_index))
    }

    /// The GPU if it works, otherwise the CPU, loading directly from `path`.
    pub fn preferring_gpu_from_file(path: &Path) -> Result<Self, NeuralError> {
        Self::preferring(ModelSource::File(path), None)
    }

    /// [`Self::preferring_gpu_from_file`] for a model with several outputs.
    pub fn preferring_gpu_from_file_with_output(
        path: &Path,
        output_index: usize,
    ) -> Result<Self, NeuralError> {
        Self::preferring(ModelSource::File(path), Some(output_index))
    }

    fn preferring(
        source: ModelSource<'_>,
        output_index: Option<usize>,
    ) -> Result<Self, NeuralError> {
        let (session, backend) = open_preferring_gpu(source)?;
        Self::from_session(session, backend, output_index)
    }

    #[must_use]
    pub const fn backend(&self) -> Backend {
        self.backend
    }
}

/// ONNX Runtime session supporting multiple named inputs and outputs of
/// arbitrary float32 tensor rank (e.g. split encoder/decoder graphs).
pub struct OrtSession {
    session: Mutex<Session>,
    backend: Backend,
    input_names: Vec<String>,
    output_names: Vec<String>,
}

impl OrtSession {
    /// Load a model from memory on `backend`; fails if `backend` is unavailable.
    pub fn from_bytes(bytes: &[u8], backend: Backend) -> Result<Self, NeuralError> {
        let session = open_session(ModelSource::Bytes(bytes), backend)?;
        Ok(Self::from_session(session, backend))
    }

    /// Load a model from `path` on `backend`; fails if `backend` is unavailable.
    pub fn from_file(path: &Path, backend: Backend) -> Result<Self, NeuralError> {
        let session = open_session(ModelSource::File(path), backend)?;
        Ok(Self::from_session(session, backend))
    }

    /// The GPU if it works, otherwise the CPU, loading directly from `path`.
    pub fn preferring_gpu_from_file(path: &Path) -> Result<Self, NeuralError> {
        let (session, backend) = open_preferring_gpu(ModelSource::File(path))?;
        Ok(Self::from_session(session, backend))
    }

    fn from_session(session: Session, backend: Backend) -> Self {
        let input_names = session
            .inputs()
            .iter()
            .map(|outlet| outlet.name().to_owned())
            .collect();
        let output_names = session
            .outputs()
            .iter()
            .map(|outlet| outlet.name().to_owned())
            .collect();
        Self {
            session: Mutex::new(session),
            backend,
            input_names,
            output_names,
        }
    }

    #[must_use]
    pub const fn backend(&self) -> Backend {
        self.backend
    }

    /// Input tensor names declared by the ONNX graph, in declaration order.
    #[must_use]
    pub fn input_names(&self) -> &[String] {
        &self.input_names
    }

    /// Output tensor names declared by the ONNX graph, in declaration order.
    #[must_use]
    pub fn output_names(&self) -> &[String] {
        &self.output_names
    }
}

impl SessionRunner for OrtSession {
    fn run(&self, inputs: &[(&str, &Tensor)]) -> Result<Vec<(String, Tensor)>, NeuralError> {
        if inputs.is_empty() {
            return Err(NeuralError::invalid_input(
                "session run requires at least one input tensor",
            ));
        }
        let mut ort_inputs: Vec<(Cow<'_, str>, SessionInputValue<'_>)> =
            Vec::with_capacity(inputs.len());
        for &(name, tensor) in inputs {
            let view =
                TensorRef::from_array_view((tensor.shape(), tensor.data())).map_err(runtime)?;
            ort_inputs.push((Cow::Borrowed(name), SessionInputValue::from(view)));
        }
        let mut session = self.session.lock().map_err(|_| NeuralError::Runtime {
            reason: "the inference session was poisoned by an earlier panic".to_owned(),
        })?;
        let outputs = session.run(ort_inputs).map_err(runtime)?;
        let mut named_outputs = Vec::with_capacity(outputs.len());
        for (name, value) in &outputs {
            let (shape, data) = value.try_extract_tensor::<f32>().map_err(runtime)?;
            let dims = shape
                .iter()
                .map(|&d| {
                    usize::try_from(d).map_err(|_| NeuralError::Runtime {
                        reason: format!("output '{name}' returned negative dimension {d}"),
                    })
                })
                .collect::<Result<Vec<usize>, _>>()?;
            named_outputs.push((name.to_owned(), Tensor::new(dims, data.to_vec())?));
        }
        Ok(named_outputs)
    }

    fn description(&self) -> String {
        self.backend.to_string()
    }
}

fn open_session(source: ModelSource<'_>, backend: Backend) -> Result<Session, NeuralError> {
    if let ModelSource::File(path) = source {
        require_regular_file(path)?;
    }
    let mut builder = base_builder()?;
    if backend == Backend::Gpu {
        builder = builder
            .with_execution_providers([ort::ep::WebGPU::default().build().error_on_failure()])
            .map_err(runtime)?;
    }
    match source {
        ModelSource::Bytes(bytes) => builder.commit_from_memory(bytes),
        ModelSource::File(path) => builder.commit_from_file(path),
    }
    .map_err(runtime)
}

fn open_preferring_gpu(source: ModelSource<'_>) -> Result<(Session, Backend), NeuralError> {
    match open_session(source, Backend::Gpu) {
        Ok(session) => Ok((session, Backend::Gpu)),
        Err(error) => {
            if matches!(
                error,
                NeuralError::ModelMissing { .. } | NeuralError::ModelUnreadable { .. }
            ) {
                return Err(error);
            }
            tracing::warn!(
                %error,
                library = WEBGPU_LIBRARY,
                "the WebGPU provider is unavailable; neural inference falls back to the CPU"
            );
            let session = open_session(source, Backend::Cpu)?;
            Ok((session, Backend::Cpu))
        }
    }
}

/// Check that ONNX Runtime accepts the model at `path` on the CPU, whatever its
/// inputs and outputs (an installer validates package components this way;
/// each task's loader checks the tensor layout it needs).
pub fn check_onnx_file(path: &Path) -> Result<(), NeuralError> {
    require_regular_file(path)?;
    base_builder()?.commit_from_file(path).map_err(runtime)?;
    Ok(())
}

fn require_regular_file(path: &Path) -> Result<(), NeuralError> {
    let display = path.display().to_string();
    let metadata = std::fs::metadata(path).map_err(|error| match error.kind() {
        std::io::ErrorKind::NotFound => NeuralError::ModelMissing {
            path: display.clone(),
        },
        _ => NeuralError::ModelUnreadable {
            path: display.clone(),
            reason: error.to_string(),
        },
    })?;
    if !metadata.is_file() {
        return Err(NeuralError::ModelUnreadable {
            path: display,
            reason: "model path is not a regular file".to_owned(),
        });
    }
    Ok(())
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
