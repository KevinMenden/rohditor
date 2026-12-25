// Separable box mean with clipped borders and horizontal slope mean for the guided filter
// (rohditor-mask `refine.rs`).
//
// Like `presence/blur.wgsl`, each invocation handles CHUNK samples of a line with a running sum,
// so the cost hardly depends on the radius. Borders are clipped to `[0, length)` rather than
// mirrored to match the CPU reference exactly.

struct BoxPass {
    length: u32,
    first_line: u32,
    line_count: u32,
    radius: u32,
    // 1 when the lines are the plane's columns.
    vertical: u32,
    // 1 when the pass reads the scratch texture and writes the plane.
    from_scratch: u32,
    _pad0: u32,
    _pad1: u32,
};

const CHUNK: u32 = 128u;
const EPSILON: f32 = 1e-3;

@group(0) @binding(0) var<uniform> box_pass: BoxPass;
@group(0) @binding(1) var box_source: texture_2d<f32>;
@group(0) @binding(2) var box_target: texture_storage_2d<r32float, write>;

// Extra inputs bound by `slope_horiz`. Keeping them in separate bindings avoids touching
// `box_mean_lines`'s layout.
@group(0) @binding(3) var slope_mean_guide: texture_2d<f32>;
@group(0) @binding(4) var slope_mean_guide_sq: texture_2d<f32>;
@group(0) @binding(5) var slope_mean_alpha: texture_2d<f32>;
@group(0) @binding(6) var slope_mean_cross: texture_2d<f32>;

fn plane_texel(line: u32, position: u32) -> vec2<u32> {
    let plane_line = line + box_pass.first_line;
    return select(
        vec2<u32>(position, plane_line),
        vec2<u32>(plane_line, position),
        box_pass.vertical != 0u,
    );
}

fn load_box(line: u32, position: u32) -> f32 {
    let texel = select(
        plane_texel(line, position),
        vec2<u32>(position, line),
        box_pass.from_scratch != 0u,
    );
    return textureLoad(box_source, texel, 0).r;
}

fn store_box(line: u32, position: u32, value: f32) {
    let texel = select(
        vec2<u32>(position, line),
        plane_texel(line, position),
        box_pass.from_scratch != 0u,
    );
    textureStore(box_target, texel, vec4<f32>(value, 0.0, 0.0, 1.0));
}

fn slope_at(x: u32, y: u32) -> f32 {
    let texel = vec2<i32>(i32(x), i32(y));
    let m_i = textureLoad(slope_mean_guide, texel, 0).r;
    let m_i2 = textureLoad(slope_mean_guide_sq, texel, 0).r;
    let m_p = textureLoad(slope_mean_alpha, texel, 0).r;
    let m_ip = textureLoad(slope_mean_cross, texel, 0).r;
    let var_i = max(m_i2 - m_i * m_i, 0.0);
    let cov = m_ip - m_i * m_p;
    return cov / (var_i + EPSILON);
}

@compute @workgroup_size(64, 1, 1)
fn box_mean_lines(@builtin(global_invocation_id) invocation: vec3<u32>) {
    let line = invocation.x;
    let first = invocation.y * CHUNK;
    if line >= box_pass.line_count || first >= box_pass.length {
        return;
    }
    let len = i32(box_pass.length);
    let r = i32(box_pass.radius);
    let end = min(first + CHUNK, box_pass.length);
    if r == 0 {
        for (var position = first; position < end; position += 1u) {
            store_box(line, position, load_box(line, position));
        }
        return;
    }
    let start_k = max(i32(first) - r, 0);
    let last_k = min(i32(first) + r, len - 1);
    var sum = 0.0;
    for (var k = start_k; k <= last_k; k += 1) {
        sum += load_box(line, u32(k));
    }
    for (var position = first; position < end; position += 1u) {
        let p = i32(position);
        let lo = max(p - r, 0);
        let hi = min(p + r, len - 1);
        store_box(line, position, sum / f32(hi - lo + 1));
        if p + r + 1 < len {
            sum += load_box(line, u32(p + r + 1));
        }
        if p - r >= 0 {
            sum -= load_box(line, u32(p - r));
        }
    }
}

// Computes the guided-filter slope `a = cov(I, p) / (var(I) + eps)` and performs its horizontal
// clipped-border box mean into the scratch texture (`box_target`).
@compute @workgroup_size(64, 1, 1)
fn slope_horiz(@builtin(global_invocation_id) invocation: vec3<u32>) {
    let line = invocation.x;
    let first = invocation.y * CHUNK;
    if line >= box_pass.line_count || first >= box_pass.length {
        return;
    }
    let y = line + box_pass.first_line;
    let len = i32(box_pass.length);
    let r = i32(box_pass.radius);
    let end = min(first + CHUNK, box_pass.length);
    let start_k = max(i32(first) - r, 0);
    let last_k = min(i32(first) + r, len - 1);
    var sum = 0.0;
    for (var k = start_k; k <= last_k; k += 1) {
        sum += slope_at(u32(k), y);
    }
    for (var position = first; position < end; position += 1u) {
        let p = i32(position);
        let lo = max(p - r, 0);
        let hi = min(p + r, len - 1);
        textureStore(box_target, vec2<i32>(i32(position), i32(line)), vec4<f32>(sum / f32(hi - lo + 1), 0.0, 0.0, 1.0));
        if p + r + 1 < len {
            sum += slope_at(u32(p + r + 1), y);
        }
        if p - r >= 0 {
            sum -= slope_at(u32(p - r), y);
        }
    }
}
