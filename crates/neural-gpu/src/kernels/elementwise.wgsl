// Element-wise ops that were not fused into a convolution: Add, ReLU and sigmoid. One thread
// per element; `b` is only read by Add (the runner binds `a` there for the unary ops).

const ADD: u32 = 0u;
const RELU: u32 = 1u;
const SIGMOID: u32 = 2u;

struct Params {
    count: u32,
    op: u32,
    a_offset: u32,
    b_offset: u32,
    out_offset: u32,
}

@group(0) @binding(0) var<uniform> p: Params;
@group(0) @binding(1) var<storage, read> a: array<f32>;
@group(0) @binding(2) var<storage, read> b: array<f32>;
@group(0) @binding(3) var<storage, read_write> dst: array<f32>;

@compute @workgroup_size(256)
fn main(
    @builtin(workgroup_id) group: vec3<u32>,
    @builtin(num_workgroups) groups: vec3<u32>,
    @builtin(local_invocation_index) thread: u32,
) {
    let index = (group.y * groups.x + group.x) * 256u + thread;
    if index >= p.count {
        return;
    }
    let x = a[p.a_offset + index];
    var y: f32;
    switch p.op {
        case ADD: {
            y = x + b[p.b_offset + index];
        }
        case RELU: {
            y = max(x, 0.0);
        }
        default: { // SIGMOID
            y = 1.0 / (1.0 + exp(-x));
        }
    }
    dst[p.out_offset + index] = y;
}
