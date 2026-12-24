// The camera-native pixel of a source that is one texture (preview.wgsl).
fn presence_camera_pixel(pixel: vec2<u32>) -> vec3<f32> {
    return textureLoad(source_base, vec2<i32>(pixel), 0).rgb;
}
