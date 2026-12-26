//! Small graphs with random weights, built in code.

use crate::graph::{
    Blob, Conv, CoordinateMode, FORMAT, Graph, MaxPool, Op, Resize, Tensor, TensorId, VERSION,
};

/// A convolution's attributes.
#[derive(Debug, Clone, Copy)]
pub(crate) struct ConvSpec {
    pub out_channels: u32,
    pub kernel: [u32; 2],
    pub dilation: [u32; 2],
    /// `[top, left, bottom, right]`.
    pub pads: [u32; 4],
    pub relu: bool,
    pub residual: Option<TensorId>,
}

impl ConvSpec {
    /// A "same" convolution with a square kernel and dilation.
    pub fn same(out_channels: u32, kernel: u32, dilation: u32) -> Self {
        let pad = dilation * (kernel / 2);
        Self {
            out_channels,
            kernel: [kernel; 2],
            dilation: [dilation; 2],
            pads: [pad; 4],
            relu: true,
            residual: None,
        }
    }
}

/// Deterministic values in `[-1, 1)` (xorshift).
pub(crate) struct Noise(u32);

impl Noise {
    pub fn new(seed: u32) -> Self {
        Self(seed.max(1))
    }

    pub fn next(&mut self) -> f32 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 17;
        self.0 ^= self.0 << 5;
        (self.0 >> 8) as f32 / (1 << 23) as f32 - 1.0
    }

    pub fn values(&mut self, count: usize) -> Vec<f32> {
        (0..count).map(|_| self.next()).collect()
    }
}

pub(crate) struct GraphBuilder {
    tensors: Vec<Tensor>,
    ops: Vec<Op>,
    weights: Vec<f32>,
    noise: Noise,
}

impl GraphBuilder {
    /// A graph whose input is `[1, channels, height, width]`.
    pub fn new([channels, height, width]: [u32; 3]) -> Self {
        let mut builder = Self {
            tensors: Vec::new(),
            ops: Vec::new(),
            weights: Vec::new(),
            noise: Noise::new(7),
        };
        builder.tensor([1, channels, height, width]);
        builder
    }

    pub fn input(&self) -> TensorId {
        0
    }

    pub fn shape(&self, tensor: TensorId) -> [u32; 4] {
        self.tensors[tensor].shape
    }

    fn tensor(&mut self, shape: [u32; 4]) -> TensorId {
        self.tensors.push(Tensor {
            name: format!("t{}", self.tensors.len()),
            shape,
        });
        self.tensors.len() - 1
    }

    fn blob(&mut self, count: usize, scale: f32) -> Blob {
        let offset = self.weights.len() as u64 * 4;
        let values = self.noise.values(count);
        self.weights.extend(values.iter().map(|v| v * scale));
        [offset, count as u64]
    }

    pub fn conv(&mut self, input: TensorId, spec: ConvSpec) -> TensorId {
        let [_, channels, height, width] = self.shape(input);
        let [kh, kw] = spec.kernel;
        let [dh, dw] = spec.dilation;
        let [top, left, bottom, right] = spec.pads;
        let output = self.tensor([
            1,
            spec.out_channels,
            height + top + bottom - dh * (kh - 1),
            width + left + right - dw * (kw - 1),
        ]);
        // Roughly unit-variance outputs.
        let fan_in = (channels * kh * kw) as usize;
        let scale = (3.0 / fan_in as f32).sqrt();
        let weight = self.blob(spec.out_channels as usize * fan_in, scale);
        let bias = self.blob(spec.out_channels as usize, 0.5);
        self.ops.push(Op::Conv(Conv {
            input,
            output,
            residual: spec.residual,
            kernel: spec.kernel,
            dilation: spec.dilation,
            pads: spec.pads,
            relu: spec.relu,
            weight,
            bias,
        }));
        output
    }

    /// ONNX MaxPool with `ceil_mode`.
    pub fn max_pool(
        &mut self,
        input: TensorId,
        kernel: [u32; 2],
        stride: [u32; 2],
        pads: [u32; 4],
        ceil: bool,
    ) -> TensorId {
        let [_, channels, height, width] = self.shape(input);
        let size = |size: u32, k: u32, s: u32, begin: u32, end: u32| {
            let span = size + begin + end - k;
            let mut out = if ceil { span.div_ceil(s) } else { span / s } + 1;
            if ceil && (out - 1) * s >= size + begin {
                out -= 1;
            }
            out
        };
        let output = self.tensor([
            1,
            channels,
            size(height, kernel[0], stride[0], pads[0], pads[2]),
            size(width, kernel[1], stride[1], pads[1], pads[3]),
        ]);
        self.ops.push(Op::MaxPool(MaxPool {
            input,
            output,
            kernel,
            stride,
            pads,
        }));
        output
    }

    /// Resize to `[height, width]` with scale output / input, as a Resize with `sizes`.
    pub fn resize(&mut self, input: TensorId, size: [u32; 2], mode: CoordinateMode) -> TensorId {
        let [_, channels, height, width] = self.shape(input);
        let output = self.tensor([1, channels, size[0], size[1]]);
        self.ops.push(Op::Resize(Resize {
            input,
            output,
            coordinate_mode: mode,
            scale: [
                size[0] as f32 / height as f32,
                size[1] as f32 / width as f32,
            ],
        }));
        output
    }

    pub fn concat(&mut self, inputs: &[TensorId]) -> TensorId {
        let [_, _, height, width] = self.shape(inputs[0]);
        let channels = inputs.iter().map(|&i| self.shape(i)[1]).sum();
        let output = self.tensor([1, channels, height, width]);
        self.ops.push(Op::Concat {
            inputs: inputs.to_vec(),
            output,
        });
        output
    }

    pub fn add(&mut self, a: TensorId, b: TensorId) -> TensorId {
        let output = self.tensor(self.shape(a));
        self.ops.push(Op::Add {
            inputs: [a, b],
            output,
        });
        output
    }

    pub fn relu(&mut self, input: TensorId) -> TensorId {
        let output = self.tensor(self.shape(input));
        self.ops.push(Op::Relu { input, output });
        output
    }

    pub fn sigmoid(&mut self, input: TensorId) -> TensorId {
        let output = self.tensor(self.shape(input));
        self.ops.push(Op::Sigmoid { input, output });
        output
    }

    pub fn finish(self, output: TensorId) -> Graph {
        self.finish_with_weights(output).0
    }

    /// The graph and its `weights.bin` bytes, validated.
    pub fn finish_with_weights(self, output: TensorId) -> (Graph, Vec<u8>) {
        let graph = Graph {
            format: FORMAT.to_owned(),
            version: VERSION,
            sha256: None,
            input: 0,
            output,
            tensors: self.tensors,
            ops: self.ops,
        };
        let weights: Vec<u8> = self.weights.iter().flat_map(|v| v.to_le_bytes()).collect();
        graph
            .validate(weights.len() as u64)
            .expect("the test graph is valid");
        (graph, weights)
    }
}
