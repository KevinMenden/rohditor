// Bilinear resize, one thread per output element, as onnxruntime's linear Resize: the output
// coordinate is mapped to the input with the ONNX coordinate transform, clamped to the input,
// and the two nearest samples per axis are blended. NCHW, batch 1, tensors addressed from an
// element offset (see conv.wgsl).

const HALF_PIXEL: u32 = 0u;
const PYTORCH_HALF_PIXEL: u32 = 1u;
const ALIGN_CORNERS: u32 = 2u;
const ASYMMETRIC: u32 = 3u;

struct Params {
    channels: u32,
    in_height: u32,
    in_width: u32,
    in_offset: u32,
    out_height: u32,
    out_width: u32,
    out_offset: u32,
    mode: u32,
    // The scale ONNX uses in the transform: the `scales` input, or output / input size.
    scale_y: f32,
    scale_x: f32,
}

@group(0) @binding(0) var<uniform> p: Params;
@group(0) @binding(1) var<storage, read> src: array<f32>;
@group(0) @binding(2) var<storage, read_write> dst: array<f32>;

/// The input coordinate of output coordinate `x` along one axis, clamped to the input.
fn source(x: u32, out_size: u32, in_size: u32, scale: f32) -> f32 {
    let xf = f32(x);
    var s: f32;
    switch p.mode {
        case HALF_PIXEL: {
            s = (xf + 0.5) / scale - 0.5;
        }
        case PYTORCH_HALF_PIXEL: {
            s = select(0.0, (xf + 0.5) / scale - 0.5, out_size > 1u);
        }
        case ALIGN_CORNERS: {
            s = select(0.0, xf * f32(in_size - 1u) / f32(max(out_size, 2u) - 1u), out_size > 1u);
        }
        default: { // ASYMMETRIC
            s = xf / scale;
        }
    }
    return clamp(s, 0.0, f32(in_size - 1u));
}

@compute @workgroup_size(256)
fn main(
    @builtin(workgroup_id) group: vec3<u32>,
    @builtin(num_workgroups) groups: vec3<u32>,
    @builtin(local_invocation_index) thread: u32,
) {
    let index = (group.y * groups.x + group.x) * 256u + thread;
    let out_plane = p.out_height * p.out_width;
    if index >= p.channels * out_plane {
        return;
    }
    let channel = index / out_plane;
    let sy = source((index % out_plane) / p.out_width, p.out_height, p.in_height, p.scale_y);
    let sx = source(index % p.out_width, p.out_width, p.in_width, p.scale_x);
    let y0 = u32(sy);
    let x0 = u32(sx);
    let y1 = min(y0 + 1u, p.in_height - 1u);
    let x1 = min(x0 + 1u, p.in_width - 1u);
    let fy = sy - f32(y0);
    let fx = sx - f32(x0);
    let base = p.in_offset + channel * p.in_height * p.in_width;
    let top = mix(src[base + y0 * p.in_width + x0], src[base + y0 * p.in_width + x1], fx);
    let bottom = mix(src[base + y1 * p.in_width + x0], src[base + y1 * p.in_width + x1], fx);
    dst[p.out_offset + index] = mix(top, bottom, fy);
}
