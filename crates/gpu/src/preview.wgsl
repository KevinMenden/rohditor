struct PreviewParameters {
    exposure_gain: f32,
    rendering_profile: u32,
    saturation: f32,
    vibrance: f32,
    highlights: f32,
    shadows: f32,
    whites: f32,
    blacks: f32,
    // Bit 0 is set when the tone curve LUT in adjustment_tables is not the identity, bit 3 when the
    // curve's first point was moved.
    tone_curve_active: u32,
    // The same bits for the channel curves, shifted by n for channel n (red, green, blue).
    channel_curves_active: u32,
    // The rendition: 0 for SDR, otherwise the linear headroom of the
    // extended-range (HDR) rendition, and the OKLab lightness of a neutral at it.
    rendition_headroom: f32,
    rendition_lightness_ceiling: f32,
    unused_geometry_0: u32,
    source_width: u32,
    source_height: u32,
    output_width: u32,
    output_height: u32,
    unused_geometry_1: vec2<u32>,
    output_policy: u32,
    output_policy_version: u32,
    chroma_search_iterations: u32,
    chroma_epsilon: f32,
    white_balance: vec4<f32>,
    camera_to_rec2020_row0: vec4<f32>,
    camera_to_rec2020_row1: vec4<f32>,
    camera_to_rec2020_row2: vec4<f32>,
    rec2020_to_srgb_row0: vec4<f32>,
    rec2020_to_srgb_row1: vec4<f32>,
    rec2020_to_srgb_row2: vec4<f32>,
    hsl: array<vec4<f32>, 8>,
    grading_shadows: vec4<f32>,
    grading_midtones: vec4<f32>,
    grading_highlights: vec4<f32>,
    // HSL active, grading active, shared hue shift, f32 epsilon.
    color_options: vec4<f32>,
    // recipe.color.black_and_white: the mixer amounts, then whether the mode is on and the
    // stops of an amount of 1.
    black_and_white_mixer: array<vec4<f32>, 2>,
    black_and_white_options: vec4<f32>,
    // DCP tables as [hue divisions, saturation divisions, value divisions,
    // sRGB-encoded flag]; zero hue divisions means the table is absent.
    profile_hue_sat_map: vec4<u32>,
    profile_look_table: vec4<u32>,
    // Linear Rec.2020 <-> linear ProPhoto RGB, the space DNG tables use.
    to_prophoto: array<vec4<f32>, 3>,
    from_prophoto: array<vec4<f32>, 3>,
    // Active mask layers, which range references they read (masks/masks.wgsl),
    // the origin of the brush coverage planes, and recipe.light.exposure_ev.
    mask_layer_count: u32,
    mask_reference: u32,
    coverage_origin: vec2<u32>,
    light_exposure_ev: f32,
    // recipe.effects (effects.wgsl): the vignette, then the grain.
    effects_vignette_amount: f32,
    effects_vignette_midpoint: f32,
    effects_vignette_roundness: f32,
    effects_vignette_feather: f32,
    effects_vignette_highlights: f32,
    effects_grain_amount: f32,
    effects_grain_size: f32,
    effects_grain_roughness: f32,
    // Output primaries: 0 for sRGB, 1 for Display P3 (export only). OKLab is
    // defined on linear sRGB, so P3 gamut mapping converts through it.
    output_gamut: u32,
    // Rows of OutputGeometry::to_developed: output pixel centre to developed-frame pixel
    // centre, the one geometry seam (orientation and crop).
    to_developed: array<vec4<f32>, 3>,
    rec2020_to_output: array<vec4<f32>, 3>,
    output_to_srgb: array<vec4<f32>, 3>,
    srgb_to_output: array<vec4<f32>, 3>,
    // The LUT (lut.wgsl): the first input value of each axis and the amount, which is 0 without
    // a LUT, then the last input value of each axis.
    lut_domain_min: vec4<f32>,
    lut_domain_max: vec4<f32>,
    srgb_to_rec2020: array<vec4<f32>, 3>,
    // recipe.presence (presence/presence.wgsl): texture, clarity, dehaze, then the edge of a cell
    // of the haze grid in pixels.
    presence_amounts: vec4<f32>,
    // The factors on the texture and clarity amounts at this image size.
    presence_texture_scale: f32,
    presence_clarity_scale: f32,
    // PRESENCE_* bits of the sliders the recipe or a mask layer sets.
    presence_active: u32,
    unused_presence: u32,
};

@group(0) @binding(0)
var source_base: texture_2d<f32>;

@group(0) @binding(3)
var<uniform> parameters: PreviewParameters;

// The global Light tone LUT first, then the mask tables (masks/masks.wgsl).
@group(0) @binding(4)
var<storage, read> adjustment_tables: array<f32>;

// The SDR base-rendering table, then (HDR renders only) the extended one of the rendition;
// BASE_RENDERING_LUT_SIZE (4096) entries each. Range masks always measure the SDR table.
@group(0) @binding(5)
var<storage, read> base_rendering_lut: array<f32, 8192>;

// Hue/saturation map deltas first, then the look table's, three floats per
// entry; the look table starts at PROFILE_LOOK_TABLE_OFFSET.
@group(0) @binding(6)
var<storage, read> profile_tables: array<f32>;

const LUMINANCE_RATIO_TRANSITION: f32 = 0.02;

// The developed-frame point an output pixel shows, in pixel-centre coordinates. Exact for
// orientation and crop: their matrix entries are small integers.
fn developed_point(output: vec2<u32>) -> vec2<f32> {
    let p = vec3<f32>(vec2<f32>(output), 1.0);
    let w = dot(parameters.to_developed[2].xyz, p);
    return vec2<f32>(
        dot(parameters.to_developed[0].xyz, p),
        dot(parameters.to_developed[1].xyz, p),
    ) / w;
}

fn on_pixel_centre(point: vec2<f32>) -> bool {
    return all(floor(point) == point);
}

// The developed pixel nearest to a point; masks and the developed-frame working texture
// are addressed per pixel.
fn nearest_developed_pixel(point: vec2<f32>) -> vec2<u32> {
    let last = vec2<f32>(f32(parameters.source_width - 1u), f32(parameters.source_height - 1u));
    return vec2<u32>(clamp(round(point), vec2<f32>(0.0), last));
}

// Catmull-Rom weights of the taps at offsets -1, 0, 1, 2 from floor(point), like
// rohditor_image::resample::catmull_rom_weight.
fn catmull_rom_weights(fraction: f32) -> vec4<f32> {
    let d = abs(vec4<f32>(fraction + 1.0, fraction, 1.0 - fraction, 2.0 - fraction));
    let near = 1.5 * d * d * d - 2.5 * d * d + vec4<f32>(1.0);
    let far = -0.5 * d * d * d + 2.5 * d * d - 4.0 * d + vec4<f32>(2.0);
    return select(select(vec4<f32>(0.0), far, d < vec4<f32>(2.0)), near, d <= vec4<f32>(1.0));
}

// The developed pixel of one kernel tap, clamped at the image border.
fn developed_tap(origin: vec2<f32>, offset: vec2<i32>) -> vec2<u32> {
    let last = vec2<i32>(i32(parameters.source_width) - 1, i32(parameters.source_height) - 1);
    return vec2<u32>(clamp(vec2<i32>(origin) + offset, vec2<i32>(0), last));
}

// Camera-native base at a developed-frame point: the pixel itself on a pixel centre
// (bit-identical to a gather), otherwise a clamped 4x4 Catmull-Rom sample in linear light.
fn sample_base(point: vec2<f32>) -> vec3<f32> {
    if on_pixel_centre(point) {
        return textureLoad(source_base, vec2<i32>(nearest_developed_pixel(point)), 0).rgb;
    }
    let origin = floor(point);
    let wx = catmull_rom_weights(point.x - origin.x);
    let wy = catmull_rom_weights(point.y - origin.y);
    var sum = vec3<f32>(0.0);
    for (var row = 0; row < 4; row += 1) {
        var row_sum = vec3<f32>(0.0);
        for (var column = 0; column < 4; column += 1) {
            let tap = developed_tap(origin, vec2<i32>(column - 1, row - 1));
            row_sum += textureLoad(source_base, vec2<i32>(tap), 0).rgb * wx[column];
        }
        sum += row_sum * wy[row];
    }
    return sum;
}

fn linear_srgb_to_srgb(value: f32) -> f32 {
    let clipped = clamp(value, 0.0, 1.0);
    if clipped <= 0.0031308 {
        return 12.92 * clipped;
    }
    return 1.055 * pow(clipped, 1.0 / 2.4) - 0.055;
}

// The sRGB curve without the clamp of linear_srgb_to_srgb, so over-range
// scene-linear values survive the encoded table lookup like on the CPU.
fn srgb_encode_extended(value: f32) -> f32 {
    if value <= 0.0031308 {
        return 12.92 * value;
    }
    return 1.055 * pow(value, 1.0 / 2.4) - 0.055;
}

fn srgb_to_linear_srgb(value: f32) -> f32 {
    if value <= 0.04045 {
        return value / 12.92;
    }
    return pow((value + 0.055) / 1.055, 2.4);
}

fn finite_value(value: f32) -> bool {
    return value == value && abs(value) <= 3.402823e38;
}

fn finite_rgb(value: vec3<f32>) -> bool {
    return finite_value(value.r) && finite_value(value.g) && finite_value(value.b);
}

fn in_output_gamut(value: vec3<f32>, ceiling: f32) -> bool {
    return all(value >= vec3<f32>(0.0)) && all(value <= vec3<f32>(ceiling));
}

// rohditor_color's sanitize_and_clip: NaN and -inf become 0, +inf the ceiling.
fn sanitize_and_clip(value: f32, ceiling: f32) -> f32 {
    if !finite_value(value) {
        return select(0.0, ceiling, value > 0.0);
    }
    return clamp(value, 0.0, ceiling);
}

fn clip_rgb(value: vec3<f32>, ceiling: f32) -> vec3<f32> {
    return clamp(value, vec3<f32>(0.0), vec3<f32>(ceiling));
}

fn signed_cbrt(value: f32) -> f32 {
    if value == 0.0 { return value; }
    let magnitude = abs(value);
    let estimate = pow(magnitude, 1.0 / 3.0);
    // WGSL has no cbrt intrinsic. Refine the power estimate before OKLab's
    // gamut-boundary search, where a few ulps can change a 16-bit output code.
    let refined = estimate - (estimate - magnitude / (estimate * estimate)) / 3.0;
    return sign(value) * refined;
}

fn linear_srgb_to_oklab(rgb: vec3<f32>) -> vec3<f32> {
    let lms = vec3<f32>(
        dot(vec3<f32>(0.41222146, 0.53633255, 0.051445995), rgb),
        dot(vec3<f32>(0.2119035, 0.6806995, 0.10739696), rgb),
        dot(vec3<f32>(0.08830246, 0.28171885, 0.6299787), rgb),
    );
    let roots = vec3<f32>(signed_cbrt(lms.r), signed_cbrt(lms.g), signed_cbrt(lms.b));
    return vec3<f32>(
        dot(vec3<f32>(0.21045426, 0.7936178, -0.004072047), roots),
        dot(vec3<f32>(1.9779985, -2.4285922, 0.4505937), roots),
        dot(vec3<f32>(0.025904037, 0.78277177, -0.80867577), roots),
    );
}

fn oklab_to_linear_srgb(lab: vec3<f32>) -> vec3<f32> {
    let roots = vec3<f32>(
        lab.x + 0.39633778 * lab.y + 0.21580376 * lab.z,
        lab.x - 0.105561346 * lab.y - 0.06385417 * lab.z,
        lab.x - 0.08948418 * lab.y - 1.2914855 * lab.z,
    );
    let lms = roots * roots * roots;
    return vec3<f32>(
        dot(vec3<f32>(4.0767417, -3.3077116, 0.23096994), lms),
        dot(vec3<f32>(-1.268438, 2.6097574, -0.34131938), lms),
        dot(vec3<f32>(-0.0041960863, -0.7034186, 1.7076147), lms),
    );
}

fn transform_rows(rows: array<vec4<f32>, 3>, value: vec3<f32>) -> vec3<f32> {
    return vec3<f32>(dot(rows[0].xyz, value), dot(rows[1].xyz, value), dot(rows[2].xyz, value));
}

// Linear output RGB to OKLab; the output primaries are parameters.output_gamut.
fn linear_output_to_oklab(rgb: vec3<f32>) -> vec3<f32> {
    if parameters.output_gamut == 1u {
        return linear_srgb_to_oklab(transform_rows(parameters.output_to_srgb, rgb));
    }
    return linear_srgb_to_oklab(rgb);
}

fn oklab_to_linear_output(lab: vec3<f32>) -> vec3<f32> {
    if parameters.output_gamut == 1u {
        return transform_rows(parameters.srgb_to_output, oklab_to_linear_srgb(lab));
    }
    return oklab_to_linear_srgb(lab);
}

// Chroma compression into the output gamut up to `ceiling` (1.0 for SDR, the headroom for
// the HDR rendition), rohditor_color::compress_chroma. `lightness_ceiling` is the OKLab
// lightness of a neutral at the ceiling, its cube root.
fn chroma_compress_to_output(rgb: vec3<f32>, ceiling: f32, lightness_ceiling: f32) -> vec3<f32> {
    if !finite_rgb(rgb) {
        return vec3<f32>(
            sanitize_and_clip(rgb.r, ceiling),
            sanitize_and_clip(rgb.g, ceiling),
            sanitize_and_clip(rgb.b, ceiling),
        );
    }
    if in_output_gamut(rgb, ceiling) {
        return rgb;
    }
    let lab = linear_output_to_oklab(rgb);
    if !finite_rgb(lab) {
        return clip_rgb(rgb, ceiling);
    }
    let lightness = clamp(lab.x, 0.0, lightness_ceiling);
    let chroma = length(lab.yz);
    if chroma <= parameters.chroma_epsilon {
        return clip_rgb(oklab_to_linear_output(vec3<f32>(lightness, 0.0, 0.0)), ceiling);
    }
    var lower = 0.0;
    var upper = 1.0;
    for (var iteration = 0u; iteration < parameters.chroma_search_iterations; iteration += 1u) {
        let scale = (lower + upper) * 0.5;
        let candidate = oklab_to_linear_output(vec3<f32>(lightness, lab.yz * scale));
        if finite_rgb(candidate) && in_output_gamut(candidate, ceiling) {
            lower = scale;
        } else {
            upper = scale;
        }
    }
    let mapped = oklab_to_linear_output(vec3<f32>(lightness, lab.yz * lower));
    if !finite_rgb(mapped) {
        return clip_rgb(rgb, ceiling);
    }
    return clip_rgb(mapped, ceiling);
}

fn smoothstep(edge0: f32, edge1: f32, value: f32) -> f32 {
    let normalized = clamp((value - edge0) / (edge1 - edge0), 0.0, 1.0);
    return normalized * normalized * (3.0 - 2.0 * normalized);
}

fn apply_luminance_delta(pixel: vec3<f32>, current: f32, desired: f32) -> vec3<f32> {
    if (current > 0.000001 && desired >= LUMINANCE_RATIO_TRANSITION)
        || (current < -0.000001 && desired <= -LUMINANCE_RATIO_TRANSITION) {
        return pixel * (desired / current);
    }
    let delta = desired - current;
    let additive = pixel + vec3<f32>(delta);
    if abs(current) <= 0.000001 || sign(current) != sign(desired) {
        return additive;
    }
    let ratio_weight = smoothstep(0.0, LUMINANCE_RATIO_TRANSITION, abs(desired));
    if ratio_weight <= 0.000001 {
        return additive;
    }
    let scaled = pixel * (desired / current);
    return mix(additive, scaled, ratio_weight);
}

fn apply_light_tone(pixel: vec3<f32>) -> vec3<f32> {
    return apply_light_tone_table(pixel, 0u);
}

// `table` is the first word of a 4096-entry LUT in adjustment_tables. Above 1.0 the SDR
// rendition passes luminance through; the HDR rendition continues the curve from its value at
// 1.0 with unit slope (rohditor_edit::LightToneLut::sample_extended).
fn apply_light_tone_table(pixel: vec3<f32>, table: u32) -> vec3<f32> {
    let current = dot(pixel, vec3<f32>(0.2627, 0.6780, 0.0593));
    if current > 1.0 && extended_rendition() && finite_value(current) {
        let desired = current + adjustment_tables[table + 4095u] - 1.0;
        // As the CPU: a change within f32::EPSILON leaves the pixel alone.
        if abs(desired - current) <= 1.1920929e-7 {
            return pixel;
        }
        return apply_luminance_delta(pixel, current, desired);
    }
    if current < 0.0 || current > 1.0 {
        return pixel;
    }
    let position = current * 4095.0;
    let lower = u32(floor(position));
    let upper = min(lower + 1u, 4095u);
    let desired = mix(adjustment_tables[table + lower], adjustment_tables[table + upper], position - f32(lower));
    if desired == current {
        return pixel;
    }
    return apply_luminance_delta(pixel, current, desired);
}

// Whether this render develops the extended-range (HDR) rendition.
fn extended_rendition() -> bool {
    return parameters.rendition_headroom > 0.0;
}

// The developed rendition's base rendering.
fn apply_base_rendering(pixel: vec3<f32>) -> vec3<f32> {
    return apply_base_rendering_table(pixel, select(0u, 4096u, extended_rendition()));
}

// rohditor_core::BaseRenderingLut::sample: zero and below pass through. `table` is the first
// entry of a table in base_rendering_lut: 0 for the SDR one.
fn base_rendering_value(table: u32, input: f32) -> f32 {
    if input <= 0.0 {
        return input;
    }
    let position = input / (1.0 + input) * 4095.0;
    let lower = min(u32(floor(position)), 4095u);
    let upper = min(lower + 1u, 4095u);
    return mix(
        base_rendering_lut[table + lower],
        base_rendering_lut[table + upper],
        position - f32(lower),
    );
}

// rohditor_core::BASE_RENDERING_HUE_PRESERVATION; a test in processor_tests.rs keeps the two
// equal.
const BASE_RENDERING_HUE_PRESERVATION: f32 = 0.5;

// The base tone curve on RGB: the curve maps the largest and the smallest channel, and the
// middle one is a mix of the value that keeps the hue and its own curve value
// (apply_base_rendering in rohditor-core's cpu/adjustments.rs).
fn apply_base_rendering_table(pixel: vec3<f32>, table: u32) -> vec3<f32> {
    if parameters.rendering_profile == 0u || !finite_rgb(pixel) {
        return pixel;
    }
    let maximum = max(pixel.r, max(pixel.g, pixel.b));
    let minimum = min(pixel.r, min(pixel.g, pixel.b));
    let toned_maximum = base_rendering_value(table, maximum);
    let range = maximum - minimum;
    if range <= 0.0 {
        return vec3<f32>(toned_maximum);
    }
    let toned_minimum = base_rendering_value(table, minimum);
    let hue_kept = vec3<f32>(toned_minimum)
        + (toned_maximum - toned_minimum) * ((pixel - vec3<f32>(minimum)) / range);
    let curved = vec3<f32>(
        base_rendering_value(table, pixel.r),
        base_rendering_value(table, pixel.g),
        base_rendering_value(table, pixel.b),
    );
    return mix(curved, hue_kept, BASE_RENDERING_HUE_PRESERVATION);
}

// First word of the tone curve LUT in adjustment_tables (masks/tables.rs).
const TONE_CURVE_OFFSET: u32 = 151424u;
// First word of the red channel curve LUT; green and blue follow, one LUT apart.
const CHANNEL_CURVE_OFFSET: u32 = 155520u;
const TONE_CURVE_LUT_SIZE: u32 = 4096u;

// Shift from the bit of an active curve to the one for a moved first point, in
// tone_curve_active and channel_curves_active (preview/parameters.rs).
const CURVE_START_MOVED_SHIFT: u32 = 3u;

// rohditor_edit::ToneCurveLut::sample: 4096 entries over linear 0..=1. Above 1 the curve goes on
// from its output at 1 with unit slope; below 0 it stays at its output at 0 if the first point was
// moved, and passes the input through otherwise. `offset` is the LUT's first word.
fn tone_curve_value(offset: u32, input: f32, start_moved: bool) -> f32 {
    if input > 1.0 {
        return input + (adjustment_tables[offset + 4095u] - 1.0);
    }
    if input < 0.0 {
        return select(input, adjustment_tables[offset], start_moved);
    }
    let position = input * 4095.0;
    let lower = u32(floor(position));
    let upper = min(lower + 1u, 4095u);
    return mix(
        adjustment_tables[offset + lower],
        adjustment_tables[offset + upper],
        position - f32(lower),
    );
}

fn apply_tone_curve(pixel: vec3<f32>) -> vec3<f32> {
    if parameters.tone_curve_active == 0u {
        return pixel;
    }
    let current = dot(pixel, vec3<f32>(0.2627, 0.6780, 0.0593));
    let start_moved = (parameters.tone_curve_active >> CURVE_START_MOVED_SHIFT) != 0u;
    let adjusted_luminance = tone_curve_value(TONE_CURVE_OFFSET, current, start_moved);
    let black = adjustment_tables[TONE_CURVE_OFFSET];
    if !finite_value(current) || (black == 0.0 && adjusted_luminance == current) {
        return pixel;
    }
    // Lifted black is added as gray, so noise near black is not scaled up (apply_tone_curve in
    // rohditor-core's cpu/adjustments.rs).
    return apply_luminance_delta(pixel, current, adjusted_luminance - black) + vec3<f32>(black);
}

// rohditor_edit::ChannelCurveLuts::apply: each channel with a curve goes
// through its own LUT; the others are left exactly as they are.
fn apply_channel_curves(pixel: vec3<f32>) -> vec3<f32> {
    if parameters.channel_curves_active == 0u {
        return pixel;
    }
    var result = pixel;
    for (var channel = 0u; channel < 3u; channel += 1u) {
        if (parameters.channel_curves_active & (1u << channel)) != 0u {
            result[channel] = tone_curve_value(
                CHANNEL_CURVE_OFFSET + channel * TONE_CURVE_LUT_SIZE,
                pixel[channel],
                (parameters.channel_curves_active & (1u << (channel + CURVE_START_MOVED_SHIFT))) != 0u,
            );
        }
    }
    return result;
}

// The luminance curve, then the channel curves on its result.
fn apply_tone_curves(pixel: vec3<f32>) -> vec3<f32> {
    return apply_channel_curves(apply_tone_curve(pixel));
}

fn color_saturation(pixel: vec3<f32>, luminance: f32) -> f32 {
    let chroma = max(abs(pixel.r - luminance), max(abs(pixel.g - luminance), abs(pixel.b - luminance)));
    return clamp(chroma / max(abs(luminance), 0.000001), 0.0, 1.0);
}

const PROFILE_LOOK_TABLE_OFFSET: u32 = 393216u;

fn profile_delta(offset: u32, index: u32) -> vec3<f32> {
    let base = offset + index * 3u;
    return vec3<f32>(profile_tables[base], profile_tables[base + 1u], profile_tables[base + 2u]);
}

fn rgb_to_hsv(rgb: vec3<f32>) -> vec3<f32> {
    let maximum = max(rgb.r, max(rgb.g, rgb.b));
    let minimum = min(rgb.r, min(rgb.g, rgb.b));
    if maximum <= 0.0 {
        return vec3<f32>(0.0);
    }
    let delta = maximum - minimum;
    let saturation = delta / maximum;
    if delta <= 0.0 {
        return vec3<f32>(0.0, saturation, maximum);
    }
    var hue: f32;
    if maximum == rgb.r {
        hue = (rgb.g - rgb.b) / delta;
    } else if maximum == rgb.g {
        hue = 2.0 + (rgb.b - rgb.r) / delta;
    } else {
        hue = 4.0 + (rgb.r - rgb.g) / delta;
    }
    hue = hue - 6.0 * floor(hue / 6.0);
    if hue >= 6.0 {
        hue = 0.0;
    }
    return vec3<f32>(hue, saturation, maximum);
}

fn hsv_to_rgb(hsv: vec3<f32>) -> vec3<f32> {
    let sector = floor(hsv.x);
    let fraction = hsv.x - sector;
    let p = hsv.z * (1.0 - hsv.y);
    let q = hsv.z * (1.0 - hsv.y * fraction);
    let t = hsv.z * (1.0 - hsv.y * (1.0 - fraction));
    switch i32(sector) {
        case 0: { return vec3<f32>(hsv.z, t, p); }
        case 1: { return vec3<f32>(q, hsv.z, p); }
        case 2: { return vec3<f32>(p, hsv.z, t); }
        case 3: { return vec3<f32>(p, q, hsv.z); }
        case 4: { return vec3<f32>(t, p, hsv.z); }
        default: { return vec3<f32>(hsv.z, p, q); }
    }
}

// Mirrors rohditor_color::apply_delta_table, the CPU reference.
fn apply_delta_table(header: vec4<u32>, offset: u32, rgb: vec3<f32>) -> vec3<f32> {
    if header.x == 0u || !finite_rgb(rgb) || min(rgb.r, min(rgb.g, rgb.b)) < 0.0 {
        return rgb;
    }
    let hue_divisions = header.x;
    let sat_divisions = header.y;
    let val_divisions = header.z;
    var encoded = rgb;
    if header.w != 0u {
        encoded = vec3<f32>(
            srgb_encode_extended(rgb.r),
            srgb_encode_extended(rgb.g),
            srgb_encode_extended(rgb.b),
        );
    }
    let hsv = rgb_to_hsv(encoded);
    let value = min(hsv.z, 1.0);

    var hue_scale = 0.0;
    if hue_divisions >= 2u {
        hue_scale = f32(hue_divisions) / 6.0;
    }
    let hue_scaled = hsv.x * hue_scale;
    let sat_scaled = hsv.y * f32(sat_divisions - 1u);
    let max_hue = hue_divisions - 1u;
    let max_sat = sat_divisions - 2u;
    var hue0 = u32(hue_scaled);
    let sat0 = min(u32(sat_scaled), max_sat);
    var hue1 = hue0 + 1u;
    if hue0 >= max_hue {
        hue0 = max_hue;
        hue1 = 0u;
    }
    let hue_fraction = hue_scaled - f32(hue0);
    let sat_fraction = sat_scaled - f32(sat0);

    var val0 = 0u;
    var val1 = 0u;
    var val_fraction = 0.0;
    if val_divisions >= 2u {
        let max_val = val_divisions - 1u;
        let val_scaled = value * f32(max_val);
        val0 = min(u32(val_scaled), max_val);
        val1 = val0;
        if val0 < max_val {
            val1 = val0 + 1u;
        }
        val_fraction = val_scaled - f32(val0);
    }

    let hue_step = sat_divisions;
    let val_step = sat_divisions * hue_divisions;
    var lower = vec3<f32>(0.0);
    var upper = vec3<f32>(0.0);
    for (var plane = 0u; plane < 2u; plane = plane + 1u) {
        var val = val0;
        if plane == 1u {
            val = val1;
        }
        let base = val * val_step;
        let low = profile_delta(offset, base + hue0 * hue_step + sat0) * (1.0 - sat_fraction)
            + profile_delta(offset, base + hue0 * hue_step + sat0 + 1u) * sat_fraction;
        let high = profile_delta(offset, base + hue1 * hue_step + sat0) * (1.0 - sat_fraction)
            + profile_delta(offset, base + hue1 * hue_step + sat0 + 1u) * sat_fraction;
        let blended = low * (1.0 - hue_fraction) + high * hue_fraction;
        if plane == 0u {
            lower = blended;
        } else {
            upper = blended;
        }
    }
    let delta = lower * (1.0 - val_fraction) + upper * val_fraction;

    var hue = hsv.x + delta.x * (6.0 / 360.0);
    hue = hue - 6.0 * floor(hue / 6.0);
    if hue >= 6.0 {
        hue = 0.0;
    }
    let saturation = min(hsv.y * delta.y, 1.0);
    var mapped = hsv_to_rgb(vec3<f32>(hue, saturation, hsv.z * delta.z));
    if header.w != 0u {
        mapped = vec3<f32>(
            srgb_to_linear_srgb(mapped.r),
            srgb_to_linear_srgb(mapped.g),
            srgb_to_linear_srgb(mapped.b),
        );
    }
    return mapped;
}

fn apply_profile_look(rgb: vec3<f32>) -> vec3<f32> {
    if parameters.profile_hue_sat_map.x == 0u && parameters.profile_look_table.x == 0u {
        return rgb;
    }
    var prophoto = vec3<f32>(
        dot(parameters.to_prophoto[0].xyz, rgb),
        dot(parameters.to_prophoto[1].xyz, rgb),
        dot(parameters.to_prophoto[2].xyz, rgb),
    );
    prophoto = apply_delta_table(parameters.profile_hue_sat_map, 0u, prophoto);
    prophoto = apply_delta_table(parameters.profile_look_table, PROFILE_LOOK_TABLE_OFFSET, prophoto);
    return vec3<f32>(
        dot(parameters.from_prophoto[0].xyz, prophoto),
        dot(parameters.from_prophoto[1].xyz, prophoto),
        dot(parameters.from_prophoto[2].xyz, prophoto),
    );
}

// White balance, camera matrix and profile tables: camera-native to linear Rec.2020, the
// working space. The identity for a source that is in the working space already.
fn camera_to_working(camera_native: vec3<f32>) -> vec3<f32> {
    let balanced = camera_native * parameters.white_balance.xyz;
    let base = vec3<f32>(
        dot(parameters.camera_to_rec2020_row0.xyz, balanced),
        dot(parameters.camera_to_rec2020_row1.xyz, balanced),
        dot(parameters.camera_to_rec2020_row2.xyz, balanced),
    );
    return apply_profile_look(base);
}

// A pixel after some of the per-pixel adjustments, and what the mask layers add to its texture,
// clarity and dehaze amounts.
struct DevelopedPixel {
    color: vec3<f32>,
    presence: vec3<f32>,
};

// Every per-pixel adjustment. `point` is where the pixel was sampled in the developed frame,
// which masks live in.
fn develop_adjustments(camera_native: vec3<f32>, point: vec2<f32>) -> DevelopedPixel {
    let look = camera_to_working(camera_native);
    var developed: DevelopedPixel;
    if parameters.mask_layer_count == 0u {
        let rendered = apply_base_rendering(look * parameters.exposure_gain);
        developed = DevelopedPixel(apply_tone_curves(apply_light_tone(rendered)), vec3<f32>(0.0));
    } else {
        developed = develop_masked(look, point);
    }
    developed.color = apply_lut(apply_color_controls(developed.color));
    return developed;
}

// The camera-native color sampled at a developed-frame point, with every adjustment before
// Effects.
fn develop_camera_color(camera_native: vec3<f32>, point: vec2<f32>) -> vec3<f32> {
    let developed = develop_adjustments(camera_native, point);
    return apply_presence(developed.color, developed.presence, point, PRESENCE_ALL);
}

fn apply_color_controls(toned: vec3<f32>) -> vec3<f32> {
    if parameters.black_and_white_options.x != 0.0 {
        return apply_color_grading(apply_black_and_white(toned));
    }
    let luminance = dot(toned, vec3<f32>(0.2627, 0.6780, 0.0593));
    let saturation = parameters.saturation
        * (1.0 + parameters.vibrance * (1.0 - color_saturation(toned, luminance)));
    let saturated = vec3<f32>(luminance) + saturation * (toned - vec3<f32>(luminance));
    return apply_color_grading(apply_hsl_adjustments(saturated));
}

fn develop_color(point: vec2<f32>) -> vec3<f32> {
    return develop_camera_color(sample_base(point), point);
}

// Linear Rec.2020 to the output primaries, gamut-mapped and sRGB-transfer encoded
// (Display P3 shares the sRGB transfer).
fn encode_output(adjusted: vec3<f32>) -> vec3<f32> {
    let linear_output = transform_rows(parameters.rec2020_to_output, adjusted);
    var mapped = linear_output;
    if parameters.output_policy == 1u && parameters.output_policy_version == 1u {
        mapped = chroma_compress_to_output(linear_output, 1.0, 1.0);
    }
    let encoded = vec3<f32>(
        linear_srgb_to_srgb(mapped.r),
        linear_srgb_to_srgb(mapped.g),
        linear_srgb_to_srgb(mapped.b),
    );
    return encoded;
}

// Linear Rec.2020 to the output primaries, gamut-mapped into 0..=headroom and left linear:
// the extended-range rendition (render_extended_linear_with_geometry).
fn extended_output(adjusted: vec3<f32>) -> vec3<f32> {
    let linear_output = transform_rows(parameters.rec2020_to_output, adjusted);
    let headroom = parameters.rendition_headroom;
    if parameters.output_policy == 1u && parameters.output_policy_version == 1u {
        return chroma_compress_to_output(
            linear_output,
            headroom,
            parameters.rendition_lightness_ceiling,
        );
    }
    return vec3<f32>(
        sanitize_and_clip(linear_output.r, headroom),
        sanitize_and_clip(linear_output.g, headroom),
        sanitize_and_clip(linear_output.b, headroom),
    );
}

// What an export writes for an adjusted pixel: sRGB-encoded codes in 0..=1 for the SDR
// rendition, linear values in 0..=headroom for the HDR one.
fn rendition_output(adjusted: vec3<f32>) -> vec3<f32> {
    if extended_rendition() {
        return extended_output(adjusted);
    }
    return encode_output(adjusted);
}
