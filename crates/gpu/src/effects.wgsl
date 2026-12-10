// Effects: post-crop vignette and grain on linear Rec.2020, at an output pixel, just before
// output encoding. Mirrors `rohditor_edit::EffectsField::apply` operation for operation; see
// crates/edit/src/effects.rs for what each step means. Appended after preview.wgsl.

const EFFECTS_VIGNETTE_STOPS: f32 = 3.0;
const EFFECTS_GRAIN_STOPS: f32 = 0.5;
const EFFECTS_GRAIN_REFERENCE_LONG_EDGE: f32 = 3000.0;

fn effects_smoothstep(edge0: f32, edge1: f32, value: f32) -> f32 {
    let t = clamp((value - edge0) / (edge1 - edge0), 0.0, 1.0);
    return t * t * (3.0 - 2.0 * t);
}

fn effects_vignette_stops(rgb: vec3<f32>, position: vec2<f32>, size: vec2<f32>) -> f32 {
    let centred = position / size * 2.0 - vec2<f32>(1.0);
    let long_edge = max(size.x, size.y);
    let circle = max(parameters.effects_vignette_roundness, 0.0);
    let scaled = centred * (vec2<f32>(1.0) + (size / long_edge - vec2<f32>(1.0)) * circle);
    let exponent = 2.0 + 6.0 * max(-parameters.effects_vignette_roundness, 0.0);
    let distance = pow(
        pow(max(abs(scaled.x), 1.0e-6), exponent) + pow(max(abs(scaled.y), 1.0e-6), exponent),
        1.0 / exponent,
    );
    let midpoint = 0.25 + parameters.effects_vignette_midpoint;
    let half_width = 0.02 + 0.73 * parameters.effects_vignette_feather;
    let weight = effects_smoothstep(midpoint - half_width, midpoint + half_width, distance);
    var protection = 0.0;
    if parameters.effects_vignette_amount < 0.0 {
        let luminance = rgb.r * 0.2627 + rgb.g * 0.6780 + rgb.b * 0.0593;
        protection = parameters.effects_vignette_highlights
            * effects_smoothstep(0.5, 1.0, luminance);
    }
    return parameters.effects_vignette_amount * EFFECTS_VIGNETTE_STOPS * weight
        * (1.0 - protection);
}

// lowbias32 of the lattice node, to -1..1.
fn effects_lattice_value(node: vec2<u32>, octave: u32) -> f32 {
    var hash = node.x * 0x8da6b343u + node.y * 0xd8163841u + octave * 0x9e3779b9u;
    hash ^= hash >> 16u;
    hash *= 0x7feb352du;
    hash ^= hash >> 15u;
    hash *= 0x846ca68bu;
    hash ^= hash >> 16u;
    return f32(hash >> 8u) / 8388608.0 - 1.0;
}

fn effects_fade(t: f32) -> f32 {
    return t * t * (3.0 - 2.0 * t);
}

fn effects_value_noise(lattice: vec2<f32>, octave: u32) -> f32 {
    let cell = floor(lattice);
    let fraction = lattice - cell;
    let index = vec2<u32>(cell);
    let n00 = effects_lattice_value(index, octave);
    let n10 = effects_lattice_value(index + vec2<u32>(1u, 0u), octave);
    let n01 = effects_lattice_value(index + vec2<u32>(0u, 1u), octave);
    let n11 = effects_lattice_value(index + vec2<u32>(1u, 1u), octave);
    let weight_u = effects_fade(fraction.x);
    let weight_v = effects_fade(fraction.y);
    let top = n00 + (n10 - n00) * weight_u;
    let bottom = n01 + (n11 - n01) * weight_u;
    return top + (bottom - top) * weight_v;
}

fn effects_grain_noise(position: vec2<f32>) -> f32 {
    let cell = (1.0 + 4.0 * parameters.effects_grain_size) / EFFECTS_GRAIN_REFERENCE_LONG_EDGE;
    let lattice = position / cell;
    let coarse = effects_value_noise(lattice, 0u);
    let fine = effects_value_noise(lattice * 2.0, 1u);
    let rough = parameters.effects_grain_roughness;
    let even = 1.0 - rough;
    return (even * coarse + rough * fine) / sqrt(even * even + rough * rough);
}

// `output` is the pixel in an output of `size` pixels (after crop and any resize).
fn apply_effects(rgb: vec3<f32>, output: vec2<u32>, size: vec2<u32>) -> vec3<f32> {
    let vignette_active = parameters.effects_vignette_amount != 0.0;
    let grain_active = parameters.effects_grain_amount != 0.0;
    if !vignette_active && !grain_active {
        return rgb;
    }
    let position = vec2<f32>(output) + vec2<f32>(0.5);
    let dimensions = vec2<f32>(size);
    var stops = 0.0;
    if vignette_active {
        stops += effects_vignette_stops(rgb, position, dimensions);
    }
    if grain_active {
        let long_edge = max(dimensions.x, dimensions.y);
        stops += parameters.effects_grain_amount * EFFECTS_GRAIN_STOPS
            * effects_grain_noise(position / long_edge);
    }
    return rgb * exp2(stops);
}
