// Spot heal and clone, the GPU twin of `rohditor-retouch`'s `apply_spots`. One spot at a time:
//
// 1. `gather`: the target and source pixels of the spot's window, copied out of the image first
//    because the source may overlap the target, which is written in place.
// 2. Heal only: the pull-push pyramid of `membrane.rs`, fitted to
//    `encode(target) - encode(source)` where the alpha is 0 (the ring around the target).
//    `pull_window` builds the half-resolution level from the window, `pull_level` each coarser
//    one, and `push_level` fills every level from the one above, coarsest first.
// 3. `composite`: blends the (corrected) source over the target with alpha times opacity.
//
// Pyramid texels hold the value in `xyz` and how much of the texel is known in `w`.
//
// The image is behind `load_image` and `store_image`, in bind group 1: one texture
// (`image_texture.wgsl`) or the tiled planes of a full-resolution source (`image_planes.wgsl`).

struct Dispatch {
    // Window origin and size in image pixels.
    window_x: u32,
    window_y: u32,
    window_width: u32,
    window_height: u32,
    // Source offset in whole pixels.
    offset_x: i32,
    offset_y: i32,
    image_width: u32,
    image_height: u32,
    opacity: f32,
    heal: u32,
    log_offset: f32,
    // The pyramid level written (`fine` for push, `coarse` for pull) and the one read, as
    // offsets into `pyramid` and sizes. `pull_window` and `composite` read the window itself
    // and the half-resolution level (the `coarse` fields).
    fine_start: u32,
    fine_width: u32,
    fine_height: u32,
    coarse_start: u32,
    coarse_width: u32,
    coarse_height: u32,
    // The tile grid of `image_planes.wgsl`.
    tile_width: u32,
    tile_height: u32,
    tile_columns: u32,
}

@group(0) @binding(0) var<uniform> parameters: Dispatch;
@group(0) @binding(1) var<storage, read> alpha: array<f32>;
@group(0) @binding(2) var<storage, read_write> target_pixels: array<vec4<f32>>;
@group(0) @binding(3) var<storage, read_write> source_pixels: array<vec4<f32>>;
@group(0) @binding(4) var<storage, read_write> pyramid: array<vec4<f32>>;

fn encode(value: vec3<f32>) -> vec3<f32> {
    return log(max(value, vec3<f32>(0.0)) + vec3<f32>(parameters.log_offset));
}

fn decode(value: vec3<f32>) -> vec3<f32> {
    return max(exp(value) - vec3<f32>(parameters.log_offset), vec3<f32>(0.0));
}

// The two coarse taps and the weight of the second for fine texel `index`, as `taps` in
// `membrane.rs`.
fn taps(index: u32, coarse_size: u32) -> vec3<f32> {
    let position = clamp((f32(index) + 0.5) * 0.5 - 0.5, 0.0, f32(coarse_size - 1u));
    let first = floor(position);
    return vec3<f32>(first, min(first + 1.0, f32(coarse_size - 1u)), position - first);
}

// Bilinear value of the coarse level at the centre of fine texel `(x, y)`.
fn sample_coarse(x: u32, y: u32) -> vec3<f32> {
    let width = parameters.coarse_width;
    let tx = taps(x, width);
    let ty = taps(y, parameters.coarse_height);
    let start = parameters.coarse_start;
    let a = pyramid[start + u32(ty.x) * width + u32(tx.x)].xyz;
    let b = pyramid[start + u32(ty.x) * width + u32(tx.y)].xyz;
    let c = pyramid[start + u32(ty.y) * width + u32(tx.x)].xyz;
    let d = pyramid[start + u32(ty.y) * width + u32(tx.y)].xyz;
    let top = a + (b - a) * tx.z;
    let bottom = c + (d - c) * tx.z;
    return top + (bottom - top) * ty.z;
}

@compute @workgroup_size(16, 16)
fn gather(@builtin(global_invocation_id) id: vec3<u32>) {
    if id.x >= parameters.window_width || id.y >= parameters.window_height {
        return;
    }
    let x = parameters.window_x + id.x;
    let y = parameters.window_y + id.y;
    let source = vec2<u32>(
        u32(clamp(i32(x) + parameters.offset_x, 0, i32(parameters.image_width) - 1)),
        u32(clamp(i32(y) + parameters.offset_y, 0, i32(parameters.image_height) - 1)),
    );
    let index = id.y * parameters.window_width + id.x;
    target_pixels[index] = load_image(vec2<u32>(x, y));
    source_pixels[index] = load_image(source);
}

@compute @workgroup_size(16, 16)
fn pull_window(@builtin(global_invocation_id) id: vec3<u32>) {
    if id.x >= parameters.coarse_width || id.y >= parameters.coarse_height {
        return;
    }
    var sum = vec3<f32>(0.0);
    var weight = 0.0;
    for (var fy = 2u * id.y; fy < min(2u * id.y + 2u, parameters.window_height); fy++) {
        for (var fx = 2u * id.x; fx < min(2u * id.x + 2u, parameters.window_width); fx++) {
            let index = fy * parameters.window_width + fx;
            if alpha[index] == 0.0 {
                sum += encode(target_pixels[index].xyz) - encode(source_pixels[index].xyz);
                weight += 1.0;
            }
        }
    }
    write_pulled(id.xy, sum, weight);
}

@compute @workgroup_size(16, 16)
fn pull_level(@builtin(global_invocation_id) id: vec3<u32>) {
    if id.x >= parameters.coarse_width || id.y >= parameters.coarse_height {
        return;
    }
    var sum = vec3<f32>(0.0);
    var weight = 0.0;
    for (var fy = 2u * id.y; fy < min(2u * id.y + 2u, parameters.fine_height); fy++) {
        for (var fx = 2u * id.x; fx < min(2u * id.x + 2u, parameters.fine_width); fx++) {
            let texel = pyramid[parameters.fine_start + fy * parameters.fine_width + fx];
            sum += texel.xyz * texel.w;
            weight += texel.w;
        }
    }
    write_pulled(id.xy, sum, weight);
}

// Stores the weighted average of a block in the coarse level; unknown when nothing is known.
fn write_pulled(at: vec2<u32>, sum: vec3<f32>, weight: f32) {
    var texel = vec4<f32>(0.0);
    if weight > 0.0 {
        texel = vec4<f32>(sum / weight, min(weight, 1.0));
    }
    pyramid[parameters.coarse_start + at.y * parameters.coarse_width + at.x] = texel;
}

@compute @workgroup_size(16, 16)
fn push_level(@builtin(global_invocation_id) id: vec3<u32>) {
    if id.x >= parameters.fine_width || id.y >= parameters.fine_height {
        return;
    }
    let index = parameters.fine_start + id.y * parameters.fine_width + id.x;
    let texel = pyramid[index];
    var value = texel.xyz;
    if texel.w < 1.0 {
        value = value * texel.w + sample_coarse(id.x, id.y) * (1.0 - texel.w);
    }
    pyramid[index] = vec4<f32>(value, 1.0);
}

@compute @workgroup_size(16, 16)
fn composite(@builtin(global_invocation_id) id: vec3<u32>) {
    if id.x >= parameters.window_width || id.y >= parameters.window_height {
        return;
    }
    let index = id.y * parameters.window_width + id.x;
    let amount = alpha[index] * parameters.opacity;
    if amount <= 0.0 {
        return;
    }
    let target_texel = target_pixels[index];
    var source = source_pixels[index].xyz;
    if parameters.heal != 0u {
        source = decode(encode(source) + sample_coarse(id.x, id.y));
    }
    let blended = target_texel.xyz + (source - target_texel.xyz) * amount;
    store_image(
        vec2<u32>(parameters.window_x + id.x, parameters.window_y + id.y),
        vec4<f32>(blended, target_texel.w),
    );
}
