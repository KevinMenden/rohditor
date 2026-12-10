// Shared by the convolution kernels (conv_tiled.wgsl, conv_direct.wgsl): parameters,
// bindings and the fused epilogue. Stride 1, any kernel size, dilation and padding.
//
// Tensors are NCHW with batch 1, addressed in f32 elements from a per-tensor offset, so that
// a tensor can live inside a concatenation's buffer.

const FLAG_RELU: u32 = 1u;
const FLAG_RESIDUAL: u32 = 2u;

struct Params {
    in_channels: u32,
    in_height: u32,
    in_width: u32,
    in_offset: u32,
    out_channels: u32,
    out_height: u32,
    out_width: u32,
    out_offset: u32,
    kernel_height: u32,
    kernel_width: u32,
    dilation_y: u32,
    dilation_x: u32,
    pad_top: u32,
    pad_left: u32,
    flags: u32,
    residual_offset: u32,
}

@group(0) @binding(0) var<uniform> p: Params;
@group(0) @binding(1) var<storage, read> src: array<f32>;
// [tap][in channel][out channel], then the bias [out channel].
@group(0) @binding(2) var<storage, read> weights: array<f32>;
@group(0) @binding(3) var<storage, read> residual: array<f32>;
@group(0) @binding(4) var<storage, read_write> dst: array<f32>;

/// Bias, optional ReLU, then the optional residual: U²-Net's `relu(conv(x)) + skip`.
fn store(pixel: u32, channel: u32, sum: f32) {
    let taps = p.kernel_height * p.kernel_width;
    var value = sum + weights[taps * p.in_channels * p.out_channels + channel];
    if (p.flags & FLAG_RELU) != 0u {
        value = max(value, 0.0);
    }
    let index = channel * p.out_height * p.out_width + pixel;
    if (p.flags & FLAG_RESIDUAL) != 0u {
        value += residual[p.residual_offset + index];
    }
    dst[p.out_offset + index] = value;
}
