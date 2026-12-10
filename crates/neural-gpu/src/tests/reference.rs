//! A plain CPU interpreter of [`Graph`] in f64: the meaning of each op, written from the
//! ONNX definitions, independently of the kernels.

use crate::graph::{Conv, CoordinateMode, Graph, MaxPool, Op, Resize, Tensor, le_f32s};

/// Output of `graph` on `input`.
pub(crate) fn run(graph: &Graph, weights: &[u8], input: &[f32]) -> Vec<f32> {
    let floats: Vec<f64> = le_f32s(weights).into_iter().map(f64::from).collect();
    let blob = |[offset, count]: [u64; 2]| &floats[offset as usize / 4..][..count as usize];
    let mut values: Vec<Vec<f64>> = vec![Vec::new(); graph.tensors.len()];
    values[graph.input] = input.iter().copied().map(f64::from).collect();
    for op in &graph.ops {
        let t = |id: usize| &graph.tensors[id];
        let result = match op {
            Op::Conv(conv) => {
                let residual = conv.residual.map(|r| values[r].as_slice());
                let weight = blob(conv.weight);
                let bias = blob(conv.bias);
                convolve(
                    conv,
                    &values[conv.input],
                    t(conv.input),
                    t(conv.output),
                    weight,
                    bias,
                    residual,
                )
            }
            Op::MaxPool(pool) => max_pool(pool, &values[pool.input], t(pool.input), t(pool.output)),
            Op::Resize(resize) => bilinear(
                resize,
                &values[resize.input],
                t(resize.input),
                t(resize.output),
            ),
            Op::Concat { inputs, .. } => inputs.iter().flat_map(|&i| values[i].clone()).collect(),
            Op::Add { inputs, .. } => (values[inputs[0]].iter().zip(&values[inputs[1]]))
                .map(|(a, b)| a + b)
                .collect(),
            Op::Relu { input, .. } => values[*input].iter().map(|v| v.max(0.0)).collect(),
            Op::Sigmoid { input, .. } => values[*input]
                .iter()
                .map(|v| 1.0 / (1.0 + (-v).exp()))
                .collect(),
        };
        assert_eq!(result.len() as u64, t(op.output()).elements());
        values[op.output()] = result;
    }
    values[graph.output].iter().map(|&v| v as f32).collect()
}

fn convolve(
    conv: &Conv,
    x: &[f64],
    input: &Tensor,
    output: &Tensor,
    weight: &[f64],
    bias: &[f64],
    residual: Option<&[f64]>,
) -> Vec<f64> {
    let (cin, h, w) = (
        input.channels() as i64,
        input.height() as i64,
        input.width() as i64,
    );
    let (cout, oh, ow) = (
        output.channels() as i64,
        output.height() as i64,
        output.width() as i64,
    );
    let [kh, kw] = conv.kernel.map(i64::from);
    let [dh, dw] = conv.dilation.map(i64::from);
    let (top, left) = (i64::from(conv.pads[0]), i64::from(conv.pads[1]));
    let mut y = vec![0.0; (cout * oh * ow) as usize];
    for o in 0..cout {
        for oy in 0..oh {
            for ox in 0..ow {
                let mut sum = bias[o as usize];
                for c in 0..cin {
                    for ky in 0..kh {
                        for kx in 0..kw {
                            let (iy, ix) = (oy + ky * dh - top, ox + kx * dw - left);
                            if iy < 0 || iy >= h || ix < 0 || ix >= w {
                                continue;
                            }
                            let wi = ((o * cin + c) * kh + ky) * kw + kx;
                            sum += weight[wi as usize] * x[((c * h + iy) * w + ix) as usize];
                        }
                    }
                }
                if conv.relu {
                    sum = sum.max(0.0);
                }
                let index = ((o * oh + oy) * ow + ox) as usize;
                y[index] = sum + residual.map_or(0.0, |r| r[index]);
            }
        }
    }
    y
}

fn max_pool(pool: &MaxPool, x: &[f64], input: &Tensor, output: &Tensor) -> Vec<f64> {
    let (h, w) = (input.height() as i64, input.width() as i64);
    let (oh, ow) = (output.height() as i64, output.width() as i64);
    let mut y = Vec::new();
    for c in 0..output.channels() as i64 {
        for oy in 0..oh {
            for ox in 0..ow {
                let y0 = oy * i64::from(pool.stride[0]) - i64::from(pool.pads[0]);
                let x0 = ox * i64::from(pool.stride[1]) - i64::from(pool.pads[1]);
                let mut value = f64::NEG_INFINITY;
                for iy in y0.max(0)..(y0 + i64::from(pool.kernel[0])).min(h) {
                    for ix in x0.max(0)..(x0 + i64::from(pool.kernel[1])).min(w) {
                        value = value.max(x[((c * h + iy) * w + ix) as usize]);
                    }
                }
                y.push(value);
            }
        }
    }
    y
}

/// ONNX Resize (linear) source coordinate along one axis, clamped to the input.
fn source(x: usize, out: usize, input: usize, scale: f64, mode: CoordinateMode) -> f64 {
    let x = x as f64;
    let s = match mode {
        CoordinateMode::HalfPixel => (x + 0.5) / scale - 0.5,
        CoordinateMode::PytorchHalfPixel if out > 1 => (x + 0.5) / scale - 0.5,
        CoordinateMode::AlignCorners if out > 1 => x * (input - 1) as f64 / (out - 1) as f64,
        CoordinateMode::PytorchHalfPixel | CoordinateMode::AlignCorners => 0.0,
        CoordinateMode::Asymmetric => x / scale,
    };
    s.clamp(0.0, (input - 1) as f64)
}

fn bilinear(resize: &Resize, x: &[f64], input: &Tensor, output: &Tensor) -> Vec<f64> {
    let (h, w) = (input.height() as usize, input.width() as usize);
    let (oh, ow) = (output.height() as usize, output.width() as usize);
    let mut y = Vec::new();
    for c in 0..output.channels() as usize {
        let plane = &x[c * h * w..][..h * w];
        for oy in 0..oh {
            let sy = source(
                oy,
                oh,
                h,
                f64::from(resize.scale[0]),
                resize.coordinate_mode,
            );
            let (y0, fy) = (sy.floor() as usize, sy - sy.floor());
            let y1 = (y0 + 1).min(h - 1);
            for ox in 0..ow {
                let sx = source(
                    ox,
                    ow,
                    w,
                    f64::from(resize.scale[1]),
                    resize.coordinate_mode,
                );
                let (x0, fx) = (sx.floor() as usize, sx - sx.floor());
                let x1 = (x0 + 1).min(w - 1);
                let top = plane[y0 * w + x0] * (1.0 - fx) + plane[y0 * w + x1] * fx;
                let bottom = plane[y1 * w + x0] * (1.0 - fx) + plane[y1 * w + x1] * fx;
                y.push(top * (1.0 - fy) + bottom * fy);
            }
        }
    }
    y
}
