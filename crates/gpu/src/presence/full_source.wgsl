// The camera-native pixel of resident full-resolution planes, with the optics applied
// (spatial/developed_sample.wgsl).
fn presence_camera_pixel(pixel: vec2<u32>) -> vec3<f32> {
    return corrected_pixel(pixel);
}
