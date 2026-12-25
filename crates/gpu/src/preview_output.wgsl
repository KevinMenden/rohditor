@group(0) @binding(1)
var working_linear: texture_storage_2d<rgba16float, write>;

@group(0) @binding(2)
var display_srgb: texture_storage_2d<rgba8unorm, write>;

// Extended linear RGB (BT.709 primaries, 1.0 = SDR white), only bound by develop_preview_extended.
@group(0) @binding(15)
var display_extended: texture_storage_2d<rgba16float, write>;

@compute @workgroup_size(16, 16, 1)
fn develop_preview(@builtin(global_invocation_id) invocation: vec3<u32>) {
    let output = invocation.xy;
    if output.x >= parameters.output_width || output.y >= parameters.output_height {
        return;
    }
    let point = developed_point(output);
    let adjusted = develop_color(point);
    textureStore(working_linear, vec2<i32>(nearest_developed_pixel(point)), vec4<f32>(adjusted, 1.0));
    let size = vec2<u32>(parameters.output_width, parameters.output_height);
    let finished = apply_effects(adjusted, output, size);
    textureStore(display_srgb, vec2<i32>(output), vec4<f32>(encode_output(finished), 1.0));
}

// The extended-range (HDR) rendition of the same frame. The parameters hold its headroom.
@compute @workgroup_size(16, 16, 1)
fn develop_preview_extended(@builtin(global_invocation_id) invocation: vec3<u32>) {
    let output = invocation.xy;
    if output.x >= parameters.output_width || output.y >= parameters.output_height {
        return;
    }
    let size = vec2<u32>(parameters.output_width, parameters.output_height);
    let finished = apply_effects(develop_color(developed_point(output)), output, size);
    textureStore(display_extended, vec2<i32>(output), vec4<f32>(extended_output(finished), 1.0));
}
