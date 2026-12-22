// Appended to preview.wgsl and the optics region shaders: the camera-native source converted to
// the working space (`camera_to_working`), which retouch spots are applied in.
@group(1) @binding(9) var working_output: texture_storage_2d<rgba32float, write>;

// The reduced preview source, texel by texel.
@compute @workgroup_size(16, 16, 1)
fn convert_preview(@builtin(global_invocation_id) invocation: vec3<u32>) {
    if any(invocation.xy >= textureDimensions(source_base)) {
        return;
    }
    let camera_native = textureLoad(source_base, invocation.xy, 0).rgb;
    textureStore(working_output, invocation.xy, vec4<f32>(camera_to_working(camera_native), 1.0));
}

// One region of the full-resolution source, like `materialize_region`.
@compute @workgroup_size(8, 8, 1)
fn convert_region(@builtin(global_invocation_id) invocation: vec3<u32>) {
    if invocation.x >= region.z || invocation.y >= region.w {
        return;
    }
    let working = camera_to_working(corrected_pixel(region.xy + invocation.xy));
    let index = (invocation.y * region.z + invocation.x) * 3u;
    region_rgb[index] = working.r;
    region_rgb[index + 1u] = working.g;
    region_rgb[index + 2u] = working.b;
}
