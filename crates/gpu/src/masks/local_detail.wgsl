// Mask layers with their own noise reduction, moiré suppression or sharpening blend in a copy of
// the image that was developed with those settings. CPU reference: `LocalStage::blend_detail` in
// rohditor-core. A `detail_texel(copy, pixel)` for the kind of source comes from
// `masks/reduced_detail.wgsl` or `spatial/detail_planes.wgsl`.

// A copy at a developed-frame point, sampled like the image it belongs to (sample_base,
// sample_corrected).
fn sample_detail(copy: u32, point: vec2<f32>) -> vec3<f32> {
    if on_pixel_centre(point) {
        return detail_texel(copy, nearest_developed_pixel(point));
    }
    let origin = floor(point);
    let wx = catmull_rom_weights(point.x - origin.x);
    let wy = catmull_rom_weights(point.y - origin.y);
    var sum = vec3<f32>(0.0);
    for (var row = 0; row < 4; row += 1) {
        var row_sum = vec3<f32>(0.0);
        for (var column = 0; column < 4; column += 1) {
            let tap = developed_tap(origin, vec2<i32>(column - 1, row - 1));
            row_sum += detail_texel(copy, tap) * wx[column];
        }
        sum += row_sum * wy[row];
    }
    return sum;
}

// Blends the copy of every layer into `look` (the working space) in layer order.
fn blend_local_detail(
    look: vec3<f32>,
    alphas: ptr<function, array<f32, MASK_MAX_LAYERS>>,
    point: vec2<f32>,
) -> vec3<f32> {
    var blended = look;
    for (var layer = 0u; layer < parameters.mask_layer_count; layer += 1u) {
        let slot = mask_code(MASK_LAYERS_OFFSET + layer * MASK_LAYER_WORDS + MASK_DETAIL_WORD);
        let alpha = (*alphas)[layer];
        // Also skips a NaN alpha.
        if slot == 0u || !(alpha > 0.0) {
            continue;
        }
        let copy = camera_to_working(sample_detail(slot - 1u, point));
        if !finite_rgb(copy) {
            continue;
        }
        blended = select(blended + alpha * (copy - blended), copy, alpha >= 1.0);
    }
    return blended;
}
