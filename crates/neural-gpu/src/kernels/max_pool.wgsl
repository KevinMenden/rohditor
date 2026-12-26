// Max pooling, one thread per output element. Windows are clipped to the input, which is what
// ONNX's ceil mode and padding mean for a max (the padding counts as -infinity). NCHW, batch 1,
// tensors addressed from an element offset (see conv.wgsl).

struct Params {
    channels: u32,
    in_height: u32,
    in_width: u32,
    in_offset: u32,
    out_height: u32,
    out_width: u32,
    out_offset: u32,
    kernel_height: u32,
    kernel_width: u32,
    stride_y: u32,
    stride_x: u32,
    pad_top: u32,
    pad_left: u32,
}

@group(0) @binding(0) var<uniform> p: Params;
@group(0) @binding(1) var<storage, read> src: array<f32>;
@group(0) @binding(2) var<storage, read_write> dst: array<f32>;

@compute @workgroup_size(256)
fn main(
    @builtin(workgroup_id) group: vec3<u32>,
    @builtin(num_workgroups) groups: vec3<u32>,
    @builtin(local_invocation_index) thread: u32,
) {
    // Large tensors are dispatched as a 2D grid of workgroups.
    let index = (group.y * groups.x + group.x) * 256u + thread;
    let out_plane = p.out_height * p.out_width;
    if index >= p.channels * out_plane {
        return;
    }
    let channel = index / out_plane;
    let oy = (index % out_plane) / p.out_width;
    let ox = index % p.out_width;
    let y0 = i32(oy * p.stride_y) - i32(p.pad_top);
    let x0 = i32(ox * p.stride_x) - i32(p.pad_left);
    let y_begin = u32(max(y0, 0));
    let x_begin = u32(max(x0, 0));
    let y_end = u32(clamp(y0 + i32(p.kernel_height), 0, i32(p.in_height)));
    let x_end = u32(clamp(x0 + i32(p.kernel_width), 0, i32(p.in_width)));
    let base = p.in_offset + channel * p.in_height * p.in_width;
    var value = bitcast<f32>(0xff800000u); // -infinity
    for (var y = y_begin; y < y_end; y++) {
        for (var x = x_begin; x < x_end; x++) {
            value = max(value, src[base + y * p.in_width + x]);
        }
    }
    dst[p.out_offset + index] = value;
}
