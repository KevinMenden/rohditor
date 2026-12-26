//! The converted network: `graph.json` and `weights.bin`, as written by
//! `ml/rohditor_ml/masks/graph_export.py`.
//!
//! The graph is static: every tensor is a float32 NCHW tensor with batch 1 and a known shape,
//! and the ops are in topological order. [`Graph::validate`] checks everything the kernels
//! rely on (shapes, weight ranges, the order), so that a broken file fails at load, not with
//! garbage on the GPU.

use serde::Deserialize;

pub(crate) const FORMAT: &str = "rohditor-wgsl-graph";
pub(crate) const VERSION: u32 = 1;

/// Index of a tensor in [`Graph::tensors`].
pub(crate) type TensorId = usize;

#[derive(Debug, Clone, Deserialize)]
pub(crate) struct Graph {
    pub format: String,
    pub version: u32,
    /// SHA-256 hex digest of the source ONNX file this graph was converted from.
    #[serde(default)]
    pub sha256: Option<String>,
    pub input: TensorId,
    pub output: TensorId,
    pub tensors: Vec<Tensor>,
    pub ops: Vec<Op>,
}

#[derive(Debug, Clone, Deserialize)]
pub(crate) struct Tensor {
    pub name: String,
    /// `[1, channels, height, width]`.
    pub shape: [u32; 4],
}

impl Tensor {
    pub fn channels(&self) -> u32 {
        self.shape[1]
    }

    pub fn height(&self) -> u32 {
        self.shape[2]
    }

    pub fn width(&self) -> u32 {
        self.shape[3]
    }

    pub fn plane(&self) -> u64 {
        u64::from(self.height()) * u64::from(self.width())
    }

    pub fn checked_elements(&self) -> Option<u64> {
        u64::from(self.channels()).checked_mul(self.plane())
    }

    pub fn elements(&self) -> u64 {
        self.checked_elements().unwrap_or(u64::MAX)
    }
}

/// A float32 range of `weights.bin`: `[byte offset, element count]`.
pub(crate) type Blob = [u64; 2];

#[derive(Debug, Clone, Deserialize)]
#[serde(tag = "op", rename_all = "snake_case")]
pub(crate) enum Op {
    Conv(Conv),
    MaxPool(MaxPool),
    Resize(Resize),
    Concat {
        inputs: Vec<TensorId>,
        output: TensorId,
    },
    Add {
        inputs: [TensorId; 2],
        output: TensorId,
    },
    Relu {
        input: TensorId,
        output: TensorId,
    },
    Sigmoid {
        input: TensorId,
        output: TensorId,
    },
}

/// Stride 1. Output = `relu?(conv(input) + bias) + residual?`.
#[derive(Debug, Clone, Deserialize)]
pub(crate) struct Conv {
    pub input: TensorId,
    pub output: TensorId,
    pub residual: Option<TensorId>,
    /// `[height, width]`.
    pub kernel: [u32; 2],
    pub dilation: [u32; 2],
    /// `[top, left, bottom, right]`.
    pub pads: [u32; 4],
    pub relu: bool,
    /// OIHW.
    pub weight: Blob,
    pub bias: Blob,
}

/// The output shape already holds ceil or floor mode; windows are clipped to the input.
#[derive(Debug, Clone, Deserialize)]
pub(crate) struct MaxPool {
    pub input: TensorId,
    pub output: TensorId,
    pub kernel: [u32; 2],
    pub stride: [u32; 2],
    pub pads: [u32; 4],
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum CoordinateMode {
    HalfPixel,
    PytorchHalfPixel,
    AlignCorners,
    Asymmetric,
}

/// Bilinear resize to the output tensor's size.
#[derive(Debug, Clone, Deserialize)]
pub(crate) struct Resize {
    pub input: TensorId,
    pub output: TensorId,
    pub coordinate_mode: CoordinateMode,
    /// `[y, x]`: the scale ONNX uses in the coordinate transform.
    pub scale: [f32; 2],
}

impl Op {
    /// Short name of the op kind, for timings.
    pub fn kind(&self) -> &'static str {
        match self {
            Self::Conv(_) => "conv",
            Self::MaxPool(_) => "max_pool",
            Self::Resize(_) => "resize",
            Self::Concat { .. } => "concat",
            Self::Add { .. } => "add",
            Self::Relu { .. } => "relu",
            Self::Sigmoid { .. } => "sigmoid",
        }
    }

    pub fn output(&self) -> TensorId {
        match self {
            Self::Conv(conv) => conv.output,
            Self::MaxPool(pool) => pool.output,
            Self::Resize(resize) => resize.output,
            Self::Concat { output, .. }
            | Self::Add { output, .. }
            | Self::Relu { output, .. }
            | Self::Sigmoid { output, .. } => *output,
        }
    }

    /// Every tensor the op reads, the residual of a convolution included.
    pub fn inputs(&self) -> Vec<TensorId> {
        match self {
            Self::Conv(conv) => std::iter::once(conv.input).chain(conv.residual).collect(),
            Self::MaxPool(pool) => vec![pool.input],
            Self::Resize(resize) => vec![resize.input],
            Self::Concat { inputs, .. } => inputs.clone(),
            Self::Add { inputs, .. } => inputs.to_vec(),
            Self::Relu { input, .. } | Self::Sigmoid { input, .. } => vec![*input],
        }
    }
}

impl Graph {
    pub fn parse(bytes: &[u8]) -> Result<Self, String> {
        serde_json::from_slice(bytes).map_err(|error| error.to_string())
    }

    pub fn input_tensor(&self) -> &Tensor {
        &self.tensors[self.input]
    }

    pub fn output_tensor(&self) -> &Tensor {
        &self.tensors[self.output]
    }

    /// Multiply-accumulates of one pass (the convolutions only).
    pub fn macs(&self) -> u64 {
        self.ops
            .iter()
            .map(|op| match op {
                Op::Conv(conv) => {
                    let input = &self.tensors[conv.input];
                    let output = &self.tensors[conv.output];
                    let taps = u64::from(conv.kernel[0]).saturating_mul(u64::from(conv.kernel[1]));
                    output
                        .elements()
                        .saturating_mul(u64::from(input.channels()))
                        .saturating_mul(taps)
                }
                _ => 0,
            })
            .fold(0_u64, u64::saturating_add)
    }

    /// A short description of `op`, such as `conv 64->32 3x3 dilation 2 at 160x160`.
    pub fn describe(&self, op: &Op) -> String {
        let output = &self.tensors[op.output()];
        let size = format!("{}x{}", output.height(), output.width());
        match op {
            Op::Conv(conv) => {
                let input = &self.tensors[conv.input];
                let [kh, kw] = conv.kernel;
                let dilation = match conv.dilation {
                    [1, 1] => String::new(),
                    [dh, dw] if dh == dw => format!(" dilation {dh}"),
                    [dh, dw] => format!(" dilation {dh}x{dw}"),
                };
                let residual = if conv.residual.is_some() {
                    " + residual"
                } else {
                    ""
                };
                format!(
                    "conv {}->{} {kh}x{kw}{dilation}{residual} at {size}",
                    input.channels(),
                    output.channels()
                )
            }
            _ => format!("{} {} channels at {size}", op.kind(), output.channels()),
        }
    }

    /// Check the graph against itself and a `weights.bin` of `weight_bytes`.
    pub fn validate(&self, weight_bytes: u64) -> Result<(), String> {
        if self.format != FORMAT || self.version != VERSION {
            return Err(format!(
                "format {} version {}, expected {FORMAT} version {VERSION}",
                self.format, self.version
            ));
        }
        for (id, tensor) in self.tensors.iter().enumerate() {
            if tensor.shape[0] != 1 || tensor.shape[1..].contains(&0) {
                return Err(format!(
                    "tensor {id} ({}) has shape {:?}",
                    tensor.name, tensor.shape
                ));
            }
            if tensor.checked_elements().is_none_or(|n| n >= 1 << 32) {
                return Err(format!(
                    "tensor {id} ({}) has 2^32 elements or more",
                    tensor.name
                ));
            }
        }
        let count = self.tensors.len();
        if self.input >= count || self.output >= count {
            return Err("the input or output tensor does not exist".to_owned());
        }
        // Produced[t]: whether t exists before the current op runs.
        let mut produced = vec![false; count];
        produced[self.input] = true;
        for (index, op) in self.ops.iter().enumerate() {
            let fail = |reason: String| format!("op {index} ({}): {reason}", op.kind());
            for input in op.inputs() {
                if input >= count || !produced[input] {
                    return Err(fail(format!("reads tensor {input} before it is computed")));
                }
            }
            let output = op.output();
            if output >= count || produced[output] {
                return Err(fail(format!("writes tensor {output} twice")));
            }
            self.validate_op(op, weight_bytes).map_err(fail)?;
            produced[output] = true;
        }
        if !produced[self.output] || self.output == self.input {
            return Err("no op computes the output".to_owned());
        }
        Ok(())
    }

    fn validate_op(&self, op: &Op, weight_bytes: u64) -> Result<(), String> {
        let t = |id: TensorId| &self.tensors[id];
        let same_shape = |a: TensorId, b: TensorId| {
            if t(a).shape == t(b).shape {
                Ok(())
            } else {
                Err(format!("{:?} and {:?} differ", t(a).shape, t(b).shape))
            }
        };
        match op {
            Op::Conv(conv) => {
                let (input, output) = (t(conv.input), t(conv.output));
                let [kh, kw] = conv.kernel;
                let [dh, dw] = conv.dilation;
                let [top, left, bottom, right] = conv.pads;
                let size = |size: u32, begin: u32, end: u32, k: u32, d: u32| -> Option<i64> {
                    let span = i64::from(d).checked_mul(i64::from(k) - 1)?;
                    i64::from(size)
                        .checked_add(i64::from(begin))?
                        .checked_add(i64::from(end))?
                        .checked_sub(span)
                };
                if kh == 0 || kw == 0 || dh == 0 || dw == 0 {
                    return Err("empty kernel or zero dilation".to_owned());
                }
                if size(input.height(), top, bottom, kh, dh) != Some(i64::from(output.height()))
                    || size(input.width(), left, right, kw, dw) != Some(i64::from(output.width()))
                {
                    return Err(format!(
                        "output {:?} does not fit input {:?}",
                        output.shape, input.shape
                    ));
                }
                let taps = kh
                    .checked_mul(kw)
                    .ok_or_else(|| "weight count overflowed".to_owned())?;
                let weights = u64::from(output.channels())
                    .checked_mul(u64::from(input.channels()))
                    .and_then(|n| n.checked_mul(u64::from(taps)))
                    .ok_or_else(|| "weight count overflowed".to_owned())?;
                check_blob(conv.weight, weights, weight_bytes)?;
                check_blob(conv.bias, u64::from(output.channels()), weight_bytes)?;
                if let Some(residual) = conv.residual {
                    same_shape(residual, conv.output)?;
                }
            }
            Op::MaxPool(pool) => {
                let (input, output) = (t(pool.input), t(pool.output));
                if input.channels() != output.channels() || pool.kernel.contains(&0) {
                    return Err("channels differ or the kernel is empty".to_owned());
                }
                // Every window has to start inside the input, so none is empty.
                let starts_inside = |out: u32, stride: u32, pad: u32, size: u32| {
                    u64::from(out - 1) * u64::from(stride) < u64::from(size) + u64::from(pad)
                };
                if !starts_inside(
                    output.height(),
                    pool.stride[0],
                    pool.pads[0],
                    input.height(),
                ) || !starts_inside(output.width(), pool.stride[1], pool.pads[1], input.width())
                {
                    return Err("a window lies outside the input".to_owned());
                }
            }
            Op::Resize(resize) => {
                if t(resize.input).channels() != t(resize.output).channels()
                    || !resize.scale.iter().all(|s| s.is_finite() && *s > 0.0)
                {
                    return Err("channels differ or the scale is not positive".to_owned());
                }
            }
            Op::Concat { inputs, output } => {
                let channels: u64 = inputs.iter().map(|&i| u64::from(t(i).channels())).sum();
                let output = t(*output);
                if channels != u64::from(output.channels())
                    || inputs.iter().any(|&i| t(i).shape[2..] != output.shape[2..])
                {
                    return Err("the inputs do not add up to the output".to_owned());
                }
            }
            Op::Add { inputs, output } => {
                same_shape(inputs[0], *output)?;
                same_shape(inputs[1], *output)?;
            }
            Op::Relu { input, output } | Op::Sigmoid { input, output } => {
                same_shape(*input, *output)?;
            }
        }
        Ok(())
    }
}

/// Little-endian float32 values, as `weights.bin` and `.npy` files store them.
pub(crate) fn le_f32s(bytes: &[u8]) -> Vec<f32> {
    bytes
        .as_chunks::<4>()
        .0
        .iter()
        .map(|b| f32::from_le_bytes(*b))
        .collect()
}

fn check_blob([offset, count]: Blob, expected: u64, weight_bytes: u64) -> Result<(), String> {
    if count != expected {
        return Err(format!("{count} weights, expected {expected}"));
    }
    let end = count
        .checked_mul(4)
        .and_then(|bytes| bytes.checked_add(offset));
    if offset % 4 != 0 || end.is_none_or(|end| end > weight_bytes) {
        return Err(format!("weights at {offset} lie outside weights.bin"));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn validate_rejects_overflowing_tensor_elements() {
        let graph = Graph {
            format: FORMAT.to_owned(),
            version: VERSION,
            sha256: None,
            input: 0,
            output: 1,
            tensors: vec![
                Tensor {
                    name: "in".to_owned(),
                    shape: [1, 2_147_483_648, 2_147_483_648, 4],
                },
                Tensor {
                    name: "out".to_owned(),
                    shape: [1, 1, 1, 1],
                },
            ],
            ops: vec![Op::Relu {
                input: 0,
                output: 1,
            }],
        };
        assert!(graph.validate(0).is_err());
    }

    #[test]
    fn validate_rejects_overflowing_conv_kernel_and_macs_saturates() {
        let graph = Graph {
            format: FORMAT.to_owned(),
            version: VERSION,
            sha256: None,
            input: 0,
            output: 1,
            tensors: vec![
                Tensor {
                    name: "in".to_owned(),
                    shape: [1, 1, 1, 1],
                },
                Tensor {
                    name: "out".to_owned(),
                    shape: [1, 1, 1, 1],
                },
            ],
            ops: vec![Op::Conv(Conv {
                input: 0,
                output: 1,
                residual: None,
                kernel: [u32::MAX, 2],
                dilation: [1, 1],
                pads: [u32::MAX - 1, 1, 0, 0],
                relu: false,
                weight: [0, 0],
                bias: [0, 1],
            })],
        };
        assert!(graph.validate(4).is_err());
        assert_eq!(graph.macs(), u64::from(u32::MAX).saturating_mul(2));
    }

    #[test]
    fn validate_rejects_overflowing_dilation_span() {
        let graph = Graph {
            format: FORMAT.to_owned(),
            version: VERSION,
            sha256: None,
            input: 0,
            output: 1,
            tensors: vec![
                Tensor {
                    name: "in".to_owned(),
                    shape: [1, 1, 1, 1],
                },
                Tensor {
                    name: "out".to_owned(),
                    shape: [1, 1, 1, 1],
                },
            ],
            ops: vec![Op::Conv(Conv {
                input: 0,
                output: 1,
                residual: None,
                kernel: [u32::MAX, 1],
                dilation: [u32::MAX, 1],
                pads: [0, 0, 0, 0],
                relu: false,
                weight: [0, 0],
                bias: [0, 1],
            })],
        };
        assert!(graph.validate(4).is_err());
    }
}
