@group(1) @binding(7)
var spatial_display_srgb: texture_storage_2d<rgba8unorm, write>;

// Source 1:1 is dispatched in bounded row bands by the worker. Keeping the
// offset in an explicit uniform lets each completed band observe cancellation
// before the next command buffer is submitted.
struct FullOutputBand {
    first_row: u32,
    row_count: u32,
};

@group(1) @binding(8)
var<uniform> full_output_band: FullOutputBand;

// Extended linear RGB, only bound by develop_spatial_full_extended (as in preview_output.wgsl).
@group(1) @binding(9)
var spatial_display_extended: texture_storage_2d<rgba16float, write>;

// The adjusted linear Rec.2020 value of an output pixel.
fn developed_output_pixel(output: vec2<u32>) -> vec3<f32> {
    let point = developed_point(output);
    let camera_native = sample_corrected(point);
    let size = vec2<u32>(parameters.output_width, parameters.output_height);
    return apply_effects(develop_camera_color(camera_native, point), output, size);
}

@compute @workgroup_size(16, 16, 1)
fn develop_spatial_full(@builtin(global_invocation_id) invocation: vec3<u32>) {
    if invocation.x >= parameters.output_width || invocation.y >= full_output_band.row_count {
        return;
    }
    let output = vec2<u32>(invocation.x, invocation.y + full_output_band.first_row);
    let encoded = encode_output(developed_output_pixel(output));
    textureStore(spatial_display_srgb, vec2<i32>(output), vec4<f32>(encoded, 1.0));
}

// The extended-range (HDR) rendition of the same band. The parameters hold its headroom.
@compute @workgroup_size(16, 16, 1)
fn develop_spatial_full_extended(@builtin(global_invocation_id) invocation: vec3<u32>) {
    if invocation.x >= parameters.output_width || invocation.y >= full_output_band.row_count {
        return;
    }
    let output = vec2<u32>(invocation.x, invocation.y + full_output_band.first_row);
    let extended = extended_output(developed_output_pixel(output));
    textureStore(spatial_display_extended, vec2<i32>(output), vec4<f32>(extended, 1.0));
}
