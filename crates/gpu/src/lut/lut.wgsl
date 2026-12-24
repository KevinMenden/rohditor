// The 3D LUT, the last per-pixel adjustment. CPU reference: core/src/cpu/lut.rs, and
// CubeLut::sample in the lut crate for the lookup.

// The table, red along x. Read texel by texel: a sampler would interpolate trilinearly.
@group(0) @binding(8)
var lut_table: texture_3d<f32>;

// Tetrahedral interpolation: from the grid cell's low corner to its high one, one axis at a
// time, the axis with the largest fraction first.
fn sample_lut(color: vec3<f32>) -> vec3<f32> {
    let size = textureDimensions(lut_table).x;
    let low = parameters.lut_domain_min.xyz;
    let high = parameters.lut_domain_max.xyz;
    let position = clamp((color - low) / (high - low), vec3<f32>(0.0), vec3<f32>(1.0))
        * f32(size - 1u);
    var corner = min(vec3<u32>(position), vec3<u32>(size - 2u));
    let fraction = position - vec3<f32>(corner);
    var order = vec3<u32>(0u, 1u, 2u);
    if fraction[order.x] < fraction[order.y] { order = order.yxz; }
    if fraction[order.y] < fraction[order.z] { order = order.xzy; }
    if fraction[order.x] < fraction[order.y] { order = order.yxz; }
    let weights = vec4<f32>(
        1.0 - fraction[order.x],
        fraction[order.x] - fraction[order.y],
        fraction[order.y] - fraction[order.z],
        fraction[order.z],
    );
    var result = textureLoad(lut_table, corner, 0).rgb * weights.x;
    for (var step = 0u; step < 3u; step += 1u) {
        corner[order[step]] += 1u;
        result += textureLoad(lut_table, corner, 0).rgb * weights[step + 1u];
    }
    return result;
}

// Mix the LUT's color into a working-space pixel, in linear light. Colors outside sRGB are
// clipped before the lookup; the extended rendition instead scales a pixel above 1.0 onto the
// edge of the LUT's range and its result back.
fn apply_lut(pixel: vec3<f32>) -> vec3<f32> {
    let amount = parameters.lut_domain_min.w;
    if amount == 0.0 { return pixel; }
    let linear = vec3<f32>(
        dot(parameters.rec2020_to_srgb_row0.xyz, pixel),
        dot(parameters.rec2020_to_srgb_row1.xyz, pixel),
        dot(parameters.rec2020_to_srgb_row2.xyz, pixel),
    );
    if !finite_rgb(linear) { return pixel; }
    var scale = 1.0;
    if extended_rendition() {
        scale = max(1.0, max(linear.r, max(linear.g, linear.b)));
    }
    // linear_srgb_to_srgb clamps its input to 0..=1.
    let encoded = vec3<f32>(
        linear_srgb_to_srgb(linear.r / scale),
        linear_srgb_to_srgb(linear.g / scale),
        linear_srgb_to_srgb(linear.b / scale),
    );
    // A table may hold values outside the range it stands for.
    let looked_up = clamp(sample_lut(encoded), vec3<f32>(0.0), vec3<f32>(1.0));
    let decoded = vec3<f32>(
        srgb_to_linear_srgb(looked_up.r),
        srgb_to_linear_srgb(looked_up.g),
        srgb_to_linear_srgb(looked_up.b),
    ) * scale;
    return pixel + amount * (transform_rows(parameters.srgb_to_rec2020, decoded) - pixel);
}
