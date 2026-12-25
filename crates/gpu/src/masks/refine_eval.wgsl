// Evaluation passes for edge-aware mask refinement (rohditor-core `cpu/refined_masks.rs`).
// Appended to the color shader and a `presence_camera_pixel` for the kind of source.

struct RefineEvalPass {
    // Active layer index in the packed mask tables.
    layer: u32,
    // First developed-frame row covered by this dispatch.
    first_row: u32,
    row_count: u32,
    // Refinement strength (`0..=1`) as float bits.
    strength: f32,
};

@group(1) @binding(0) var<uniform> refine_pass: RefineEvalPass;
@group(1) @binding(1) var refine_out_a: texture_storage_2d<r32float, write>;
@group(1) @binding(2) var refine_out_b: texture_storage_2d<r32float, write>;
@group(1) @binding(3) var refine_in_mean_guide: texture_2d<f32>;
@group(1) @binding(4) var refine_in_mean_slope: texture_2d<f32>;

// rohditor_color::rec2020_encoded_luminance, mapping non-finite values to 0.0 so NaN cannot
// spread through the box filter windows.
fn mask_refine_guide(look: vec3<f32>) -> f32 {
    let luminance = dot(look, vec3<f32>(0.2627, 0.6780, 0.0593));
    if !finite_value(luminance) {
        return 0.0;
    }
    if luminance >= 1.0 {
        return 1.0;
    }
    return linear_srgb_to_srgb(max(luminance, 0.0));
}

fn refine_raw_alpha(layer: u32, pixel: vec2<u32>, look: vec3<f32>) -> f32 {
    let reference = measure_mask_reference(look);
    let alpha = mask_layer_raw_alpha(layer, pixel, reference);
    return select(0.0, alpha, finite_value(alpha));
}

@compute @workgroup_size(16, 16, 1)
fn write_guide(@builtin(global_invocation_id) invocation: vec3<u32>) {
    if invocation.x >= parameters.source_width || invocation.y >= refine_pass.row_count {
        return;
    }
    let pixel = vec2<u32>(invocation.x, invocation.y + refine_pass.first_row);
    let guide = mask_refine_guide(camera_to_working(presence_camera_pixel(pixel)));
    let texel = vec2<i32>(pixel);
    textureStore(refine_out_a, texel, vec4<f32>(guide, 0.0, 0.0, 1.0));
    textureStore(refine_out_b, texel, vec4<f32>(guide * guide, 0.0, 0.0, 1.0));
}

@compute @workgroup_size(16, 16, 1)
fn write_alpha_and_cross(@builtin(global_invocation_id) invocation: vec3<u32>) {
    if invocation.x >= parameters.source_width || invocation.y >= refine_pass.row_count {
        return;
    }
    let pixel = vec2<u32>(invocation.x, invocation.y + refine_pass.first_row);
    let look = camera_to_working(presence_camera_pixel(pixel));
    let guide = mask_refine_guide(look);
    let alpha = refine_raw_alpha(refine_pass.layer, pixel, look);
    let texel = vec2<i32>(pixel);
    textureStore(refine_out_a, texel, vec4<f32>(alpha, 0.0, 0.0, 1.0));
    textureStore(refine_out_b, texel, vec4<f32>(guide * alpha, 0.0, 0.0, 1.0));
}

@compute @workgroup_size(16, 16, 1)
fn write_refined(@builtin(global_invocation_id) invocation: vec3<u32>) {
    if invocation.x >= parameters.source_width || invocation.y >= refine_pass.row_count {
        return;
    }
    let pixel = vec2<u32>(invocation.x, invocation.y + refine_pass.first_row);
    let look = camera_to_working(presence_camera_pixel(pixel));
    let guide = mask_refine_guide(look);
    let alpha = refine_raw_alpha(refine_pass.layer, pixel, look);
    let texel = vec2<i32>(pixel);
    let mean_guide = textureLoad(refine_in_mean_guide, texel, 0).r;
    let mean_slope = textureLoad(refine_in_mean_slope, texel, 0).r;
    let snapped = clamp(alpha + refine_pass.strength * mean_slope * (guide - mean_guide), 0.0, 1.0);
    textureStore(refine_out_a, texel, vec4<f32>(snapped, 0.0, 0.0, 1.0));
}
