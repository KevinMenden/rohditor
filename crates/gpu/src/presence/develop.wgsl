// The passes that develop the whole frame to find out what presence needs from it. Appended to
// the color shader and a `presence_camera_pixel` for the kind of source (presence/passes.rs).

struct PresencePass {
    // PRESENCE_* bits of the sliders to apply before measuring.
    stages: u32,
    // The rows of the developed frame that this dispatch covers.
    first_row: u32,
    row_count: u32,
    // Edge of a haze grid cell; first_row is a multiple of it in reduce_haze.
    cell: u32,
};

@group(1) @binding(10) var<uniform> presence_pass: PresencePass;
@group(1) @binding(11) var presence_luma: texture_storage_2d<r32float, write>;
@group(1) @binding(12) var<storage, read_write> haze_means: array<vec4<f32>>;

fn presence_input(pixel: vec2<u32>) -> vec3<f32> {
    let developed = develop_adjustments(presence_camera_pixel(pixel), vec2<f32>(pixel));
    return apply_presence(
        developed.color,
        developed.presence,
        vec2<f32>(pixel),
        presence_pass.stages,
    );
}

// The encoded luma that clarity or texture blurs.
@compute @workgroup_size(16, 16, 1)
fn write_presence_luma(@builtin(global_invocation_id) invocation: vec3<u32>) {
    if invocation.x >= parameters.source_width || invocation.y >= presence_pass.row_count {
        return;
    }
    let pixel = vec2<u32>(invocation.x, invocation.y + presence_pass.first_row);
    let luma = presence_encoded_luma(presence_input(pixel));
    textureStore(presence_luma, vec2<i32>(pixel), vec4<f32>(luma, 0.0, 0.0, 1.0));
}

// The mean color of each cell of the haze grid. Negative or non-finite samples count as black.
@compute @workgroup_size(4, 4, 1)
fn reduce_haze(@builtin(global_invocation_id) invocation: vec3<u32>) {
    let size = vec2<u32>(parameters.source_width, parameters.source_height);
    let cell = invocation.xy + vec2<u32>(0u, presence_pass.first_row / presence_pass.cell);
    let first = cell * presence_pass.cell;
    let end = min(
        first + vec2<u32>(presence_pass.cell),
        vec2<u32>(size.x, min(size.y, presence_pass.first_row + presence_pass.row_count)),
    );
    if first.x >= end.x || first.y >= end.y {
        return;
    }
    var sum = vec3<f32>(0.0);
    for (var y = first.y; y < end.y; y += 1u) {
        for (var x = first.x; x < end.x; x += 1u) {
            let color = presence_input(vec2<u32>(x, y));
            let finite = vec3<bool>(
                finite_value(color.r),
                finite_value(color.g),
                finite_value(color.b),
            );
            sum += select(vec3<f32>(0.0), max(color, vec3<f32>(0.0)), finite);
        }
    }
    let count = (end.x - first.x) * (end.y - first.y);
    let grid_width = (size.x + presence_pass.cell - 1u) / presence_pass.cell;
    haze_means[cell.y * grid_width + cell.x] = vec4<f32>(sum / f32(count), 0.0);
}
