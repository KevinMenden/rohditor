// Spatially corrected camera-native color at a developed-frame point, the counterpart of
// sample_base (preview.wgsl) for the spatial pipelines: the pixel itself on a pixel centre,
// otherwise a clamped 4x4 Catmull-Rom sample in linear light.
fn corrected_pixel(pixel: vec2<u32>) -> vec3<f32> {
    return vec3<f32>(
        corrected_channel(pixel, 0u),
        corrected_channel(pixel, 1u),
        corrected_channel(pixel, 2u),
    );
}

fn sample_corrected(point: vec2<f32>) -> vec3<f32> {
    if on_pixel_centre(point) {
        return corrected_pixel(nearest_developed_pixel(point));
    }
    let origin = floor(point);
    let wx = catmull_rom_weights(point.x - origin.x);
    let wy = catmull_rom_weights(point.y - origin.y);
    var sum = vec3<f32>(0.0);
    for (var row = 0; row < 4; row += 1) {
        var row_sum = vec3<f32>(0.0);
        for (var column = 0; column < 4; column += 1) {
            let tap = developed_tap(origin, vec2<i32>(column - 1, row - 1));
            row_sum += corrected_pixel(tap) * wx[column];
        }
        sum += row_sum * wy[row];
    }
    return sum;
}
