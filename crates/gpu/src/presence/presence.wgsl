// Presence: texture, clarity and dehaze, after the per-pixel adjustments and before Effects.
// CPU reference: rohditor-detail `presence/`, whose constants this file repeats; the parity
// tests in presence/tests.rs hold the two together.
//
// Each slider needs something from the pixel's surroundings, which earlier passes prepare for
// the whole developed frame (presence/mod.rs): dehaze a coarse grid, clarity and texture one
// blurred plane each. What is left here is per pixel, so every output path samples the
// developed frame as it does without presence.

const PRESENCE_TEXTURE: u32 = 1u;
const PRESENCE_CLARITY: u32 = 2u;
const PRESENCE_DEHAZE: u32 = 4u;
const PRESENCE_ALL: u32 = 7u;

// Per cell the coefficients (a, b) of the transmission `a * guide + b`; the first texel of the
// extra last row is the atmospheric light.
@group(0) @binding(9) var presence_haze: texture_2d<f32>;
// The blurred encoded luma of the developed frame, as each of the two stages finds it.
@group(0) @binding(10) var presence_clarity_base: texture_2d<f32>;
@group(0) @binding(11) var presence_texture_base: texture_2d<f32>;

const PRESENCE_ENCODING_FLOOR: f32 = 1.0e-4;
const PRESENCE_GAIN_FLOOR: f32 = 1.0e-3;
const PRESENCE_SHADOW_KNEE: f32 = 0.12;
const PRESENCE_CLARITY_TONE_FLOOR: f32 = 0.3;
const PRESENCE_TEXTURE_EDGE_TOLERANCE: f32 = 0.08;
const PRESENCE_CLARITY_EDGE_TOLERANCE: f32 = 0.15;
const PRESENCE_MIN_TRANSMISSION: f32 = 0.25;
const PRESENCE_FULL_VEIL_TRANSMISSION: f32 = 0.4;

fn presence_encode(luma: f32) -> f32 {
    return sqrt(max(luma, 0.0) + PRESENCE_ENCODING_FLOOR);
}

fn presence_decode(encoded: f32) -> f32 {
    return max(encoded * encoded - PRESENCE_ENCODING_FLOOR, 0.0);
}

fn presence_encoded_luma(pixel: vec3<f32>) -> f32 {
    let luma = dot(pixel, vec3<f32>(0.2627, 0.6780, 0.0593));
    return presence_encode(select(0.0, luma, finite_value(luma)));
}

// The haze grid at a developed-frame point: bilinear between cell centres.
fn sample_haze(point: vec2<f32>) -> vec2<f32> {
    let last = vec2<f32>(textureDimensions(presence_haze) - vec2<u32>(1u, 2u));
    let position = clamp(
        (point + vec2<f32>(0.5)) / parameters.presence_amounts.w - vec2<f32>(0.5),
        vec2<f32>(0.0),
        last,
    );
    let low = floor(position);
    let high = min(low + vec2<f32>(1.0), last);
    let t = position - low;
    let top = mix(
        textureLoad(presence_haze, vec2<i32>(low), 0).xy,
        textureLoad(presence_haze, vec2<i32>(vec2<f32>(high.x, low.y)), 0).xy,
        t.x,
    );
    let bottom = mix(
        textureLoad(presence_haze, vec2<i32>(vec2<f32>(low.x, high.y)), 0).xy,
        textureLoad(presence_haze, vec2<i32>(high), 0).xy,
        t.x,
    );
    return mix(top, bottom, t.y);
}

fn apply_dehaze(pixel: vec3<f32>, amount: f32, point: vec2<f32>) -> vec3<f32> {
    if amount == 0.0 {
        return pixel;
    }
    let airlight = textureLoad(
        presence_haze,
        vec2<u32>(0u, textureDimensions(presence_haze).y - 1u),
        0,
    ).rgb;
    if amount < 0.0 {
        let veil = 1.0 + amount * (1.0 - PRESENCE_FULL_VEIL_TRANSMISSION);
        return pixel * veil + airlight * (1.0 - veil);
    }
    let guide = presence_encode(dot(max(pixel, vec3<f32>(0.0)), vec3<f32>(0.2627, 0.6780, 0.0593)));
    let haze = sample_haze(point);
    let measured = clamp(haze.x * guide + haze.y, 0.0, 1.0);
    let transmission = max(1.0 - amount * (1.0 - measured), PRESENCE_MIN_TRANSMISSION);
    return max((pixel - airlight) / transmission + airlight, min(pixel, vec3<f32>(0.0)));
}

// A blurred plane at a developed-frame point, sampled like sample_base.
fn sample_presence_base(plane: texture_2d<f32>, point: vec2<f32>) -> f32 {
    if on_pixel_centre(point) {
        return textureLoad(plane, vec2<i32>(nearest_developed_pixel(point)), 0).r;
    }
    let origin = floor(point);
    let wx = catmull_rom_weights(point.x - origin.x);
    let wy = catmull_rom_weights(point.y - origin.y);
    var sum = 0.0;
    for (var row = 0; row < 4; row += 1) {
        var row_sum = 0.0;
        for (var column = 0; column < 4; column += 1) {
            let tap = developed_tap(origin, vec2<i32>(column - 1, row - 1));
            row_sum += textureLoad(plane, vec2<i32>(tap), 0).r * wx[column];
        }
        sum += row_sum * wy[row];
    }
    return sum;
}

// Strengthen or soften the difference between the pixel's encoded luma and the blurred one.
fn apply_presence_band(
    pixel: vec3<f32>,
    amount: f32,
    base: f32,
    edge_tolerance: f32,
    favour_midtones: bool,
) -> vec3<f32> {
    let encoded = presence_encoded_luma(pixel);
    let detail = encoded - base;
    let edge = detail / edge_tolerance;
    var weight = 1.0 / (1.0 + edge * edge);
    if favour_midtones {
        let tone = clamp(base, 0.0, 1.0);
        weight *= PRESENCE_CLARITY_TONE_FLOOR
            + (1.0 - PRESENCE_CLARITY_TONE_FLOOR) * 4.0 * tone * (1.0 - tone);
    }
    if amount > 0.0 {
        let t = clamp(base / PRESENCE_SHADOW_KNEE, 0.0, 1.0);
        weight *= t * t * (3.0 - 2.0 * t);
    }
    let desired = presence_decode(encoded + amount * weight * detail);
    let current = presence_decode(encoded);
    return pixel * ((desired + PRESENCE_GAIN_FLOOR) / (current + PRESENCE_GAIN_FLOOR));
}

// The sliders among `stages` (PRESENCE_* bits) on an adjusted pixel at a developed-frame point.
// `offsets` is what the mask layers add to texture, clarity and dehaze there.
fn apply_presence(
    pixel: vec3<f32>,
    offsets: vec3<f32>,
    point: vec2<f32>,
    stages: u32,
) -> vec3<f32> {
    let run = parameters.presence_active & stages;
    if run == 0u {
        return pixel;
    }
    let amounts = clamp(
        parameters.presence_amounts.xyz + offsets,
        vec3<f32>(-1.0),
        vec3<f32>(1.0),
    );
    var result = pixel;
    if (run & PRESENCE_DEHAZE) != 0u {
        result = apply_dehaze(result, amounts.z, point);
    }
    if (run & PRESENCE_CLARITY) != 0u && amounts.y != 0.0 {
        result = apply_presence_band(
            result,
            amounts.y * parameters.presence_clarity_scale,
            sample_presence_base(presence_clarity_base, point),
            PRESENCE_CLARITY_EDGE_TOLERANCE,
            true,
        );
    }
    if (run & PRESENCE_TEXTURE) != 0u && amounts.x != 0.0 {
        result = apply_presence_band(
            result,
            amounts.x * parameters.presence_texture_scale,
            sample_presence_base(presence_texture_base, point),
            PRESENCE_TEXTURE_EDGE_TOLERANCE,
            false,
        );
    }
    return result;
}
