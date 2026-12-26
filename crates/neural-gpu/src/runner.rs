//! [`WgslRunner`]: a converted network on a caller's wgpu device.

use std::io::ErrorKind;
use std::path::Path;
use std::sync::{Mutex, mpsc};

use rohditor_neural::{ModelId, NeuralError, TileRunner, TileTensor};
use sha2::{Digest, Sha256};
use wgpu::util::DeviceExt as _;

use crate::error_scopes::ErrorScopes;
use crate::graph::{Conv, Graph, Op, le_f32s};
use crate::kernels::{Dispatch, Elementwise, Kernels, TensorRef};
use crate::plan::{Location, Plan};

/// Name of the static graph manifest inside a converted model directory.
pub const GRAPH_FILE: &str = "graph.json";
/// Name of the packed float32 weights file inside a converted model directory.
pub const WEIGHTS_FILE: &str = "weights.bin";

/// Whether `model_dir` contains both [`GRAPH_FILE`] and [`WEIGHTS_FILE`].
#[must_use]
pub fn has_graph(model_dir: &Path) -> bool {
    model_dir.join(GRAPH_FILE).is_file() && model_dir.join(WEIGHTS_FILE).is_file()
}

/// Whether `model_dir/graph.json` parses and records `expected_source_sha256` as its source hash.
#[must_use]
pub fn graph_matches_source(model_dir: &Path, expected_source_sha256: &str) -> bool {
    std::fs::read(model_dir.join(GRAPH_FILE))
        .ok()
        .and_then(|bytes| Graph::parse(&bytes).ok())
        .is_some_and(|graph| graph.sha256.as_deref() == Some(expected_source_sha256))
}

/// Runs a network converted by `ml/rohditor_ml/masks/graph_export.py` with WGSL compute
/// shaders on the caller's device.
///
/// Everything is prepared at load: weights are uploaded (one buffer per convolution),
/// activations are planned into a few reused buffers (see `plan.rs`), and every op's
/// pipeline and bind group is created. A run uploads the input, records the whole network
/// into one command encoder and reads back the output.
pub struct WgslRunner {
    id: ModelId,
    device: wgpu::Device,
    queue: wgpu::Queue,
    pub(crate) steps: Vec<Step>,
    pub(crate) kinds: Vec<&'static str>,
    /// Per op, for profiles: see [`Graph::describe`].
    pub(crate) details: Vec<String>,
    buffers: Vec<wgpu::Buffer>,
    input: Location,
    input_shape: [usize; 4],
    output: Location,
    output_shape: [usize; 4],
    readback: wgpu::Buffer,
    macs: u64,
    weight_bytes: u64,
    activation_bytes: u64,
    /// Runs share the activation and readback buffers, so they take turns.
    run_lock: Mutex<()>,
}

/// The GPU work of one op.
pub(crate) enum Step {
    Dispatch(Dispatch),
    /// A Concat: copies of the inputs that were not written in place.
    Copies(Vec<ConcatCopy>),
}

pub(crate) struct ConcatCopy {
    source: Location,
    target: Location,
    elements: u64,
}

impl WgslRunner {
    /// Load `model_dir/graph.json` and `model_dir/weights.bin`.
    pub fn load(
        model_dir: &Path,
        device: wgpu::Device,
        queue: wgpu::Queue,
    ) -> Result<Self, NeuralError> {
        Self::load_checked(model_dir, None, device, queue)?.ok_or_else(|| NeuralError::Runtime {
            reason: "unexpected source hash mismatch".to_owned(),
        })
    }

    /// Load `model_dir/graph.json` and `model_dir/weights.bin` only if `graph.json`'s recorded
    /// source `sha256` equals `expected_source_sha256`. Returns `Ok(None)` without reading
    /// `weights.bin` or touching the GPU when the checksum is missing or differs.
    pub fn load_for_source(
        model_dir: &Path,
        expected_source_sha256: &str,
        device: wgpu::Device,
        queue: wgpu::Queue,
    ) -> Result<Option<Self>, NeuralError> {
        Self::load_checked(model_dir, Some(expected_source_sha256), device, queue)
    }

    fn load_checked(
        model_dir: &Path,
        expected_source_sha256: Option<&str>,
        device: wgpu::Device,
        queue: wgpu::Queue,
    ) -> Result<Option<Self>, NeuralError> {
        let unreadable = |path: &Path, reason: String| NeuralError::ModelUnreadable {
            path: path.display().to_string(),
            reason,
        };
        let read_file = |path: &Path| {
            std::fs::read(path).map_err(|error| match error.kind() {
                ErrorKind::NotFound => NeuralError::ModelMissing {
                    path: path.display().to_string(),
                },
                _ => unreadable(path, error.to_string()),
            })
        };
        let graph_path = model_dir.join(GRAPH_FILE);
        let graph_bytes = read_file(&graph_path)?;
        let graph = Graph::parse(&graph_bytes).map_err(|reason| unreadable(&graph_path, reason))?;
        if let Some(expected) = expected_source_sha256
            && graph.sha256.as_deref() != Some(expected)
        {
            return Ok(None);
        }
        let weights_path = model_dir.join(WEIGHTS_FILE);
        let weights = read_file(&weights_path)?;
        graph
            .validate(weights.len() as u64)
            .map_err(|reason| unreadable(&graph_path, reason))?;
        let id = ModelId::from_wgsl_graph(
            Sha256::digest(&graph_bytes).into(),
            Sha256::digest(&weights).into(),
        );
        Self::from_graph_with_id(&graph, &weights, id, device, queue).map(Some)
    }

    /// The cache identity of the loaded graph and weights.
    #[must_use]
    pub const fn model_id(&self) -> ModelId {
        self.id
    }

    /// A validated graph and its `weights.bin` bytes.
    #[cfg_attr(not(test), allow(dead_code))]
    pub(crate) fn from_graph(
        graph: &Graph,
        weights: &[u8],
        device: wgpu::Device,
        queue: wgpu::Queue,
    ) -> Result<Self, NeuralError> {
        let id = ModelId::from_wgsl_graph([0; 32], Sha256::digest(weights).into());
        Self::from_graph_with_id(graph, weights, id, device, queue)
    }

    pub(crate) fn from_graph_with_id(
        graph: &Graph,
        weights: &[u8],
        id: ModelId,
        device: wgpu::Device,
        queue: wgpu::Queue,
    ) -> Result<Self, NeuralError> {
        let scopes = ErrorScopes::push(&device);
        let runner = Self::build(graph, weights, id, device.clone(), queue);
        if let Some(error) = scopes.finish() {
            return Err(NeuralError::Runtime {
                reason: format!("could not set up the network on the GPU: {error}"),
            });
        }
        runner
    }

    fn build(
        graph: &Graph,
        weights: &[u8],
        id: ModelId,
        device: wgpu::Device,
        queue: wgpu::Queue,
    ) -> Result<Self, NeuralError> {
        let runtime = |reason: String| NeuralError::Runtime { reason };
        let plan = Plan::new(graph);
        let limits = device.limits();
        let max_binding = limits
            .max_storage_buffer_binding_size
            .min(limits.max_buffer_size);
        let buffers = plan
            .buffer_sizes
            .iter()
            .map(|&elements| {
                let size = elements.max(1) * 4;
                if size > max_binding {
                    return Err(runtime(format!(
                        "an activation buffer of {size} bytes exceeds the device's limit of {max_binding}"
                    )));
                }
                Ok(device.create_buffer(&wgpu::BufferDescriptor {
                    label: Some("neural activations"),
                    size,
                    usage: wgpu::BufferUsages::STORAGE
                        | wgpu::BufferUsages::COPY_SRC
                        | wgpu::BufferUsages::COPY_DST,
                    mapped_at_creation: false,
                }))
            })
            .collect::<Result<Vec<_>, _>>()?;

        let kernels = Kernels::new(&device);
        let tensor = |id: usize| {
            let location = plan.locations[id];
            TensorRef {
                buffer: &buffers[location.buffer],
                // Tensors and so their offsets stay below 2^32 elements (`Graph::validate`), and
                // a buffer holds one tensor group.
                offset: location.offset as u32,
                tensor: &graph.tensors[id],
            }
        };
        let mut steps = Vec::with_capacity(graph.ops.len());
        let mut weight_bytes = 0;
        for op in &graph.ops {
            let step = match op {
                Op::Conv(conv) => {
                    let data = conv_weights(graph, conv, weights);
                    weight_bytes += data.len() as u64 * 4;
                    if data.len() as u64 * 4 > max_binding {
                        return Err(runtime(format!(
                            "a convolution's {} weights exceed the device's binding limit",
                            data.len()
                        )));
                    }
                    let buffer = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
                        label: Some("neural conv weights"),
                        contents: bytemuck::cast_slice(&data),
                        usage: wgpu::BufferUsages::STORAGE,
                    });
                    let residual = conv.residual.map(tensor);
                    let dispatch = kernels
                        .conv(
                            &device,
                            conv,
                            tensor(conv.input),
                            residual,
                            &buffer,
                            tensor(conv.output),
                        )
                        .map_err(runtime)?;
                    Step::Dispatch(dispatch)
                }
                Op::MaxPool(pool) => Step::Dispatch(kernels.max_pool(
                    &device,
                    pool,
                    tensor(pool.input),
                    tensor(pool.output),
                )),
                Op::Resize(resize) => Step::Dispatch(kernels.resize(
                    &device,
                    resize,
                    tensor(resize.input),
                    tensor(resize.output),
                )),
                Op::Add { inputs, output } => Step::Dispatch(kernels.elementwise(
                    &device,
                    Elementwise::Add,
                    tensor(inputs[0]),
                    Some(tensor(inputs[1])),
                    tensor(*output),
                )),
                Op::Relu { input, output } => Step::Dispatch(kernels.elementwise(
                    &device,
                    Elementwise::Relu,
                    tensor(*input),
                    None,
                    tensor(*output),
                )),
                Op::Sigmoid { input, output } => Step::Dispatch(kernels.elementwise(
                    &device,
                    Elementwise::Sigmoid,
                    tensor(*input),
                    None,
                    tensor(*output),
                )),
                Op::Concat { inputs, output } => {
                    Step::Copies(concat_copies(graph, &plan, inputs, *output))
                }
            };
            steps.push(step);
        }

        let output = graph.output_tensor();
        let readback = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("neural output readback"),
            size: output.elements() * 4,
            usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
            mapped_at_creation: false,
        });
        let shape = |shape: [u32; 4]| shape.map(|dim| dim as usize);
        Ok(Self {
            id,
            steps,
            kinds: graph.ops.iter().map(Op::kind).collect(),
            details: graph.ops.iter().map(|op| graph.describe(op)).collect(),
            input: plan.locations[graph.input],
            input_shape: shape(graph.input_tensor().shape),
            output: plan.locations[graph.output],
            output_shape: shape(output.shape),
            readback,
            macs: graph.macs(),
            weight_bytes,
            activation_bytes: plan.bytes(),
            buffers,
            device,
            queue,
            run_lock: Mutex::new(()),
        })
    }

    /// Multiply-accumulates of one pass, for throughput figures.
    #[must_use]
    pub fn macs(&self) -> u64 {
        self.macs
    }

    /// Bytes of weights on the GPU.
    #[must_use]
    pub fn weight_bytes(&self) -> u64 {
        self.weight_bytes
    }

    /// Bytes of the activation buffers on the GPU, after reuse.
    #[must_use]
    pub fn activation_bytes(&self) -> u64 {
        self.activation_bytes
    }

    /// Ops in the converted graph, Concats included.
    #[must_use]
    pub fn op_count(&self) -> usize {
        self.steps.len()
    }

    /// `[1, channels, height, width]` of the input.
    #[must_use]
    pub fn input_shape(&self) -> [usize; 4] {
        self.input_shape
    }

    pub(crate) fn device(&self) -> &wgpu::Device {
        &self.device
    }

    pub(crate) fn queue(&self) -> &wgpu::Queue {
        &self.queue
    }

    /// Take the run lock and upload `input`.
    pub(crate) fn begin(
        &self,
        input: &TileTensor,
    ) -> Result<std::sync::MutexGuard<'_, ()>, NeuralError> {
        if input.shape() != self.input_shape {
            return Err(NeuralError::InvalidInput {
                reason: format!(
                    "the network takes {:?}, got {:?}",
                    self.input_shape,
                    input.shape()
                ),
            });
        }
        let guard = self
            .run_lock
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        self.queue.write_buffer(
            &self.buffers[self.input.buffer],
            self.input.offset * 4,
            bytemuck::cast_slice(input.data()),
        );
        Ok(guard)
    }

    /// Record op `index`. With `timestamps` (a query set and a query index `q`), a dispatch
    /// writes queries `q` (begin) and `q + 1` (end).
    pub(crate) fn record(
        &self,
        index: usize,
        encoder: &mut wgpu::CommandEncoder,
        timestamps: Option<(&wgpu::QuerySet, u32)>,
    ) {
        match &self.steps[index] {
            Step::Dispatch(dispatch) => {
                let mut pass = encoder.begin_compute_pass(&wgpu::ComputePassDescriptor {
                    label: None,
                    timestamp_writes: timestamps.map(|(query_set, query)| {
                        wgpu::ComputePassTimestampWrites {
                            query_set,
                            beginning_of_pass_write_index: Some(query),
                            end_of_pass_write_index: Some(query + 1),
                        }
                    }),
                });
                dispatch.record(&mut pass);
            }
            Step::Copies(copies) => {
                for copy in copies {
                    encoder.copy_buffer_to_buffer(
                        &self.buffers[copy.source.buffer],
                        copy.source.offset * 4,
                        &self.buffers[copy.target.buffer],
                        copy.target.offset * 4,
                        copy.elements * 4,
                    );
                }
            }
        }
    }

    /// Record the copy of the output into the readback buffer.
    pub(crate) fn record_readback(&self, encoder: &mut wgpu::CommandEncoder) {
        encoder.copy_buffer_to_buffer(
            &self.buffers[self.output.buffer],
            self.output.offset * 4,
            &self.readback,
            0,
            self.readback.size(),
        );
    }

    /// Wait for the submitted work and read the output back.
    pub(crate) fn finish(&self) -> Result<TileTensor, NeuralError> {
        let runtime = |reason: String| NeuralError::Runtime { reason };
        let (sender, receiver) = mpsc::channel();
        self.readback
            .slice(..)
            .map_async(wgpu::MapMode::Read, move |result| {
                drop(sender.send(result));
            });
        self.device
            .poll(wgpu::PollType::wait_indefinitely())
            .map_err(|error| runtime(error.to_string()))?;
        receiver
            .recv()
            .map_err(|error| runtime(error.to_string()))?
            .map_err(|error| runtime(error.to_string()))?;
        let data = {
            let mapped = self
                .readback
                .slice(..)
                .get_mapped_range()
                .map_err(|error| runtime(error.to_string()))?;
            bytemuck::cast_slice::<u8, f32>(&mapped).to_vec()
        };
        self.readback.unmap();
        let [_, channels, height, width] = self.output_shape;
        TileTensor::new(channels, height, width, data)
    }
}

impl TileRunner for WgslRunner {
    fn run_tile(&self, input: &TileTensor) -> Result<TileTensor, NeuralError> {
        let _guard = self.begin(input)?;
        let scopes = ErrorScopes::push(&self.device);
        let mut encoder = self
            .device
            .create_command_encoder(&wgpu::CommandEncoderDescriptor {
                label: Some("neural network"),
            });
        for index in 0..self.steps.len() {
            self.record(index, &mut encoder, None);
        }
        self.record_readback(&mut encoder);
        self.queue.submit([encoder.finish()]);
        if let Some(error) = scopes.finish() {
            return Err(NeuralError::Runtime {
                reason: error.to_string(),
            });
        }
        self.finish()
    }

    fn description(&self) -> String {
        "GPU (WGSL)".to_owned()
    }
}

/// A convolution's weights as the conv kernels read them: OIHW reordered to `[tap][in][out]`,
/// so that a workgroup's output channels are contiguous, followed by the bias.
fn conv_weights(graph: &Graph, conv: &Conv, weights: &[u8]) -> Vec<f32> {
    let read = |[offset, count]: [u64; 2]| {
        let start = offset as usize;
        le_f32s(&weights[start..start + count as usize * 4])
    };
    let oihw = read(conv.weight);
    let outputs = graph.tensors[conv.output].channels() as usize;
    let inputs = graph.tensors[conv.input].channels() as usize;
    let taps = (conv.kernel[0] * conv.kernel[1]) as usize;
    let mut data = vec![0.0; oihw.len()];
    for o in 0..outputs {
        for i in 0..inputs {
            for tap in 0..taps {
                data[(tap * inputs + i) * outputs + o] = oihw[(o * inputs + i) * taps + tap];
            }
        }
    }
    data.extend(read(conv.bias));
    data
}

/// The copies a Concat needs: one per input that was not written in place.
fn concat_copies(graph: &Graph, plan: &Plan, inputs: &[usize], output: usize) -> Vec<ConcatCopy> {
    let mut channel = 0;
    let mut copies = Vec::new();
    let target = plan.locations[output];
    for &input in inputs {
        let tensor = &graph.tensors[input];
        if !plan.in_place[input] {
            copies.push(ConcatCopy {
                source: plan.locations[input],
                target: Location {
                    buffer: target.buffer,
                    offset: target.offset + channel * tensor.plane(),
                },
                elements: tensor.elements(),
            });
        }
        channel += u64::from(tensor.channels());
    }
    copies
}

#[cfg(test)]
mod unit_tests {
    use super::*;

    #[test]
    fn has_graph_requires_both_files() {
        let dir = std::env::temp_dir().join(format!(
            "rohditor-neural-gpu-has-graph-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("temp dir");

        assert!(!has_graph(&dir));
        std::fs::write(dir.join(GRAPH_FILE), b"{}").expect("write graph");
        assert!(!has_graph(&dir));
        std::fs::write(dir.join(WEIGHTS_FILE), b"").expect("write weights");
        assert!(has_graph(&dir));
        std::fs::remove_file(dir.join(GRAPH_FILE)).expect("remove graph");
        assert!(!has_graph(&dir));

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn graph_matches_source_checks_recorded_sha256() {
        let dir = std::env::temp_dir().join(format!(
            "rohditor-neural-gpu-source-hash-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("temp dir");

        let no_hash = r#"{"format":"rohditor-wgsl-graph","version":1,"input":0,"output":1,"tensors":[],"ops":[]}"#;
        std::fs::write(dir.join(GRAPH_FILE), no_hash).expect("write graph");
        assert!(!graph_matches_source(&dir, "abcd"));

        let with_hash = r#"{"format":"rohditor-wgsl-graph","version":1,"sha256":"abcd","input":0,"output":1,"tensors":[],"ops":[]}"#;
        std::fs::write(dir.join(GRAPH_FILE), with_hash).expect("write graph");
        assert!(graph_matches_source(&dir, "abcd"));
        assert!(!graph_matches_source(&dir, "ef01"));

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    #[ignore = "needs a wgpu adapter"]
    fn load_reports_missing_graph_and_weights() {
        let dir = std::env::temp_dir().join(format!(
            "rohditor-neural-gpu-missing-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("temp dir");
        let (_guard, device, queue) = crate::tests::device();

        let missing_graph = WgslRunner::load(&dir, device.clone(), queue.clone());
        assert!(matches!(
            missing_graph,
            Err(NeuralError::ModelMissing { .. })
        ));

        // Valid minimal graph JSON without weights.bin.
        let minimal_graph = r#"{"format":"rohditor-wgsl-graph","version":1,"input":0,"output":1,"tensors":[{"name":"in","shape":[1,1,1,1]},{"name":"out","shape":[1,1,1,1]}],"ops":[{"op":"relu","input":0,"output":1}]}"#;
        std::fs::write(dir.join(GRAPH_FILE), minimal_graph).expect("write graph");
        let missing_weights = WgslRunner::load(&dir, device, queue);
        assert!(matches!(
            missing_weights,
            Err(NeuralError::ModelMissing { .. })
        ));

        let _ = std::fs::remove_dir_all(&dir);
    }
}
