// One box blur along the rows or the columns of a plane, with mirrored borders: a pass of the
// Gaussian approximation in rohditor-detail `presence/blur.rs`.
//
// The passes go back and forth between the plane and a scratch texture that holds only a band
// of lines, always along its x axis. Each invocation blurs CHUNK samples of a line with a
// running sum, so the cost hardly depends on the radius and rounding cannot build up.
struct BlurPass {
    length: u32,
    first_line: u32,
    line_count: u32,
    radius: u32,
    // 1 when the lines are the plane's columns.
    vertical: u32,
    // 1 when the pass reads the scratch texture and writes the plane.
    from_scratch: u32,
};

@group(0) @binding(0) var<uniform> blur: BlurPass;
@group(0) @binding(1) var blur_source: texture_2d<f32>;
@group(0) @binding(2) var blur_target: texture_storage_2d<r32float, write>;

const CHUNK: u32 = 128u;

fn plane_texel(line: u32, position: u32) -> vec2<u32> {
    let plane_line = line + blur.first_line;
    return select(
        vec2<u32>(position, plane_line),
        vec2<u32>(plane_line, position),
        blur.vertical != 0u,
    );
}

fn load(line: u32, index: i32) -> f32 {
    var position = u32(index);
    if index < 0 || position >= blur.length {
        let period = 2 * i32(blur.length);
        let folded = ((index % period) + period) % period;
        position = u32(select(folded, period - 1 - folded, folded >= i32(blur.length)));
    }
    let texel = select(
        plane_texel(line, position),
        vec2<u32>(position, line),
        blur.from_scratch != 0u,
    );
    return textureLoad(blur_source, texel, 0).r;
}

fn store(line: u32, position: u32, value: f32) {
    let texel = select(
        vec2<u32>(position, line),
        plane_texel(line, position),
        blur.from_scratch != 0u,
    );
    textureStore(blur_target, texel, vec4<f32>(value, 0.0, 0.0, 1.0));
}

@compute @workgroup_size(64, 1, 1)
fn blur_lines(@builtin(global_invocation_id) invocation: vec3<u32>) {
    let line = invocation.x;
    let first = invocation.y * CHUNK;
    if line >= blur.line_count || first >= blur.length {
        return;
    }
    let radius = i32(blur.radius);
    let end = min(first + CHUNK, blur.length);
    if radius == 0 {
        for (var position = first; position < end; position += 1u) {
            store(line, position, load(line, i32(position)));
        }
        return;
    }
    let window = f32(2 * radius + 1);
    var sum = 0.0;
    for (var offset = -radius; offset <= radius; offset += 1) {
        sum += load(line, i32(first) + offset);
    }
    for (var position = first; position < end; position += 1u) {
        store(line, position, sum / window);
        let x = i32(position);
        sum += load(line, x + radius + 1) - load(line, x - radius);
    }
}
