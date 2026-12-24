// GPU port of Opposed highlight handling (rohditor-highlight `opposed.rs`,
// algorithm version 5). The cell and per-site steps run here; the region
// labels and border ratios between them are computed on the CPU from
// the downloaded cell grid and uploaded as `labels` and `corrections`.
// Constants and decision rules mirror `opposed.rs` and `support.rs` exactly.

struct OpposedParameters {
    width: u32,
    height: u32,
    tile_width: u32,
    tile_height: u32,
    columns: u32,
    bayer_pattern: u32,
    cell_width: u32,
    cell_height: u32,
    // The tile written by one `reconstruct` dispatch.
    tile_left: u32,
    tile_top: u32,
    tile_layer: u32,
    tile_extent_x: u32,
    tile_extent_y: u32,
    has_neutral_white: u32,
    _padding0: u32,
    _padding1: u32,
    // Bit patterns of the red, green and blue detection levels.
    detection_bits: vec4<u32>,
    // Bit patterns of the red, green and blue neutral white samples.
    white_bits: vec4<u32>,
};

// Means of the unclipped positive samples per channel; flags bits 0..3 mark
// usable channels, bits 3..6 suspected-clipped channels (`CellSummary`).
struct Cell {
    means: vec3<f32>,
    flags: u32,
};

// Counter words, shared by both passes.
const SUSPECTED: u32 = 0u;
const SUSPECTED_BY_CHANNEL: u32 = 1u; // 1..=3
const NON_FINITE: u32 = 4u;
const RECONSTRUCTED: u32 = 5u;
const CHANGED: u32 = 6u;
const FALLBACK: u32 = 7u;
const FULLY_UNSUPPORTED: u32 = 8u;
const NEUTRALISED: u32 = 9u;

// opposed.rs
const FIRST_RADIUS: u32 = 1u;
const LAST_RADIUS: u32 = 3u;
const MAX_CANDIDATES: u32 = 48u;
const MIN_CANDIDATES: u32 = 3u;
const MAXIMUM_ESTIMATE_MULTIPLIER: f32 = 4.0;
// support.rs
const DARK_SUPPORT_FRACTION: f32 = 0.2;
const CROSS_CHANNEL_TOLERANCE_EV: f32 = 0.75;

@group(0) @binding(0) var normalized_input: texture_2d_array<f32>;
@group(0) @binding(1) var<storage, read_write> counters: array<atomic<u32>, 12>;
@group(0) @binding(2) var<uniform> parameters: OpposedParameters;
@group(0) @binding(3) var<storage, read_write> cells_output: array<Cell>;

@group(0) @binding(4) var reconstructed_output: texture_storage_2d_array<r32float, write>;
@group(0) @binding(5) var<storage, read> cells: array<Cell>;
@group(0) @binding(6) var<storage, read> labels: array<u32>;
// Per (label, slot): channel ratio, support log ratio, has value, has ratio.
@group(0) @binding(7) var<storage, read> corrections: array<vec4<f32>>;

fn bayer_channel(pattern: u32, x: u32, y: u32) -> u32 {
    let index = ((y & 1u) << 1u) | (x & 1u);
    // 0 = red, 1 = green, 2 = blue. Values mirror BayerPattern::color_at.
    if pattern == 0u { // RGGB
        return array<u32, 4>(0u, 1u, 1u, 2u)[index];
    }
    if pattern == 1u { // BGGR
        return array<u32, 4>(2u, 1u, 1u, 0u)[index];
    }
    if pattern == 2u { // GRBG
        return array<u32, 4>(1u, 0u, 2u, 1u)[index];
    }
    // GBRG
    return array<u32, 4>(1u, 2u, 0u, 1u)[index];
}

fn is_finite(value: f32) -> bool {
    return (bitcast<u32>(value) & 0x7f800000u) != 0x7f800000u;
}

fn detection_level(channel: u32) -> f32 {
    return bitcast<f32>(parameters.detection_bits[channel]);
}

/// Sample at crop coordinates, wherever its tile lies in the array.
fn load_sample(x: u32, y: u32) -> f32 {
    let tile_x = x / parameters.tile_width;
    let tile_y = y / parameters.tile_height;
    let local = vec2<i32>(
        i32(x - tile_x * parameters.tile_width),
        i32(y - tile_y * parameters.tile_height),
    );
    let layer = tile_y * parameters.columns + tile_x;
    return textureLoad(normalized_input, local, i32(layer), 0).x;
}

// ---- Pass 1: cell summaries (`CellSummaries::build`) and validation. ----

@compute @workgroup_size(8, 8, 1)
fn summarize_cells(@builtin(global_invocation_id) invocation: vec3<u32>) {
    if invocation.x >= parameters.cell_width || invocation.y >= parameters.cell_height {
        return;
    }
    var sums = vec3<f32>(0.0);
    var counts = vec3<u32>(0u);
    var flags = 0u;
    // Raster order inside the cell, like the CPU, so sums round identically.
    for (var dy = 0u; dy < 2u; dy++) {
        let y = invocation.y * 2u + dy;
        if y >= parameters.height {
            break;
        }
        for (var dx = 0u; dx < 2u; dx++) {
            let x = invocation.x * 2u + dx;
            if x >= parameters.width {
                break;
            }
            let channel = bayer_channel(parameters.bayer_pattern, x, y);
            let sample = load_sample(x, y);
            if !is_finite(sample) {
                atomicAdd(&counters[NON_FINITE], 1u);
                continue;
            }
            if sample >= detection_level(channel) {
                flags |= 1u << (channel + 3u);
                atomicAdd(&counters[SUSPECTED], 1u);
                atomicAdd(&counters[SUSPECTED_BY_CHANNEL + channel], 1u);
            } else if sample > 0.0 {
                sums[channel] += sample;
                counts[channel] += 1u;
            }
        }
    }
    var means = vec3<f32>(0.0);
    for (var channel = 0u; channel < 3u; channel++) {
        // A Bayer cell has at most two samples of a channel. Halving is exact,
        // unlike WGSL's division, so the means match the CPU bit for bit.
        if counts[channel] == 1u {
            means[channel] = sums[channel];
            flags |= 1u << channel;
        } else if counts[channel] == 2u {
            means[channel] = sums[channel] * 0.5;
            flags |= 1u << channel;
        }
    }
    cells_output[invocation.y * parameters.cell_width + invocation.x] = Cell(means, flags);
}

// ---- Pass 2: per-site estimate (`reconstruct_opposed_cancellable`). ----

struct Maybe {
    value: f32,
    ok: bool,
};

fn cell_at(x: u32, y: u32) -> Cell {
    return cells[y * parameters.cell_width + x];
}

fn is_usable(cell: Cell, channel: u32) -> bool {
    return (cell.flags & (1u << channel)) != 0u;
}

fn is_clean(cell: Cell, channel: u32) -> bool {
    return (cell.flags & (1u << (channel + 3u))) == 0u;
}

fn is_bright_clean(cell: Cell, channel: u32) -> bool {
    return is_usable(cell, channel) && is_clean(cell, channel)
        && cell.means[channel] > DARK_SUPPORT_FRACTION * detection_level(channel);
}

fn support_mask(cell: Cell, target_channel: u32) -> u32 {
    var mask = 0u;
    for (var channel = 0u; channel < 3u; channel++) {
        if channel != target_channel && is_bright_clean(cell, channel) {
            mask |= 1u << channel;
        }
    }
    return mask;
}

/// Cube root of a positive finite value, refined by one Newton step so it
/// lands within an ULP or so of `f32::cbrt`.
fn cube_root(value: f32) -> f32 {
    var root = exp2(log2(value) / 3.0);
    root = root - (root * root * root - value) / (3.0 * root * root);
    return root;
}

fn reference(cell: Cell, support: u32) -> Maybe {
    let count = countOneBits(support);
    if count == 0u {
        return Maybe(0.0, false);
    }
    if count == 1u {
        let value = cell.means[firstTrailingBit(support)];
        return Maybe(value, is_finite(value) && value > 0.0);
    }
    var sum = 0.0;
    for (var channel = 0u; channel < 3u; channel++) {
        if (support & (1u << channel)) == 0u {
            continue;
        }
        let value = cell.means[channel];
        if !is_finite(value) || value <= 0.0 {
            return Maybe(0.0, false);
        }
        sum += cube_root(value);
    }
    // Two support channels: halving is exact like the CPU's `/ 2.0`.
    let root = sum * 0.5;
    return Maybe(root * root * root, true);
}

fn target_ratio(cell: Cell, target_channel: u32, support: u32) -> Maybe {
    if !is_bright_clean(cell, target_channel) {
        return Maybe(0.0, false);
    }
    for (var channel = 0u; channel < 3u; channel++) {
        if (support & (1u << channel)) != 0u && !is_bright_clean(cell, channel) {
            return Maybe(0.0, false);
        }
    }
    let base = reference(cell, support);
    if !base.ok {
        return Maybe(0.0, false);
    }
    let value = cell.means[target_channel] / base.value;
    return Maybe(value, is_finite(value));
}

fn support_log_ratio(cell: Cell, support: u32) -> Maybe {
    if countOneBits(support) != 2u {
        return Maybe(0.0, false);
    }
    let ratio = cell.means[firstTrailingBit(support)] / cell.means[firstLeadingBit(support)];
    if !is_finite(ratio) || ratio <= 0.0 {
        return Maybe(0.0, false);
    }
    return Maybe(log2(ratio), true);
}

fn chromaticity_agrees(support: u32, support_ratio: Maybe, evidence: Maybe) -> bool {
    if countOneBits(support) < 2u {
        return true;
    }
    return support_ratio.ok && evidence.ok
        && abs(support_ratio.value - evidence.value) <= CROSS_CHANNEL_TOLERANCE_EV;
}

struct LocalRatio {
    value: f32,
    radius: u32,
    ok: bool,
};

fn local_ratio(
    target_channel: u32,
    support: u32,
    support_ratio: Maybe,
    target_x: u32,
    target_y: u32,
) -> LocalRatio {
    var values: array<f32, 48>;
    var count = 0u;
    for (var radius = FIRST_RADIUS; radius <= LAST_RADIUS; radius++) {
        let first_y = select(0u, target_y - radius, target_y >= radius);
        let last_y = min(target_y + radius, parameters.cell_height - 1u);
        let first_x = select(0u, target_x - radius, target_x >= radius);
        let last_x = min(target_x + radius, parameters.cell_width - 1u);
        for (var cell_y = first_y; cell_y <= last_y; cell_y++) {
            for (var cell_x = first_x; cell_x <= last_x; cell_x++) {
                let distance = max(
                    max(cell_x, target_x) - min(cell_x, target_x),
                    max(cell_y, target_y) - min(cell_y, target_y),
                );
                if distance != radius {
                    continue;
                }
                let candidate = cell_at(cell_x, cell_y);
                if !is_usable(candidate, target_channel) || !is_clean(candidate, target_channel) {
                    continue;
                }
                let value = target_ratio(candidate, target_channel, support);
                if !value.ok {
                    continue;
                }
                let ratio = support_log_ratio(candidate, support);
                if !chromaticity_agrees(support, support_ratio, ratio) {
                    continue;
                }
                if count < MAX_CANDIDATES {
                    values[count] = value.value;
                    count += 1u;
                }
            }
        }
        if count >= MIN_CANDIDATES {
            // Insertion sort; `total_cmp` and `<` agree on finite values.
            for (var i = 1u; i < count; i++) {
                let key = values[i];
                var j = i;
                while j > 0u && values[j - 1u] > key {
                    values[j] = values[j - 1u];
                    j -= 1u;
                }
                values[j] = key;
            }
            let middle = count / 2u;
            var median = values[middle];
            if count % 2u == 0u {
                median = (values[middle - 1u] + values[middle]) * 0.5;
            }
            return LocalRatio(median, radius, true);
        }
    }
    return LocalRatio(0.0, 0u, false);
}

/// `local_weight`: 1 at the border, falling towards the region estimate.
fn local_weight(radius: u32) -> f32 {
    return array<f32, 4>(0.0, 1.0, 2.0 / 3.0, 1.0 / 3.0)[radius];
}

/// Slot of `support` among the subsets of the channels opposing
/// `channel`: lower one alone, higher one alone, both.
fn support_pattern(channel: u32, support: u32) -> u32 {
    let lower = select(0u, 1u, channel == 0u);
    if support == (1u << lower) {
        return 0u;
    }
    if countOneBits(support) == 1u {
        return 1u;
    }
    return 2u;
}

fn estimate_site(target_cell: Cell, channel: u32, target_x: u32, target_y: u32) -> Maybe {
    let support = support_mask(target_cell, channel);
    let target_reference = reference(target_cell, support);
    if !target_reference.ok {
        return Maybe(0.0, false);
    }
    let support_ratio = support_log_ratio(target_cell, support);
    let local = local_ratio(channel, support, support_ratio, target_x, target_y);

    let label = labels[target_y * parameters.cell_width + target_x];
    let entry = corrections[label * 9u + channel * 3u + support_pattern(channel, support)];
    let border_ratio = Maybe(entry.y, entry.w != 0.0);
    let has_region = entry.z != 0.0 && chromaticity_agrees(support, support_ratio, border_ratio);

    var value = 0.0;
    if local.ok && has_region {
        let weight = local_weight(local.radius);
        value = weight * local.value + (1.0 - weight) * entry.x;
    } else if local.ok {
        value = local.value;
    } else if has_region {
        value = entry.x;
    } else {
        return Maybe(0.0, false);
    }
    let estimate = target_reference.value * value;
    return Maybe(estimate, is_finite(estimate) && estimate > 0.0);
}

/// `set_to_white`: the neutral white of a fully blown cell.
fn neutral_white(sample: f32, channel: u32) -> f32 {
    if parameters.has_neutral_white == 0u {
        return sample;
    }
    let white = bitcast<f32>(parameters.white_bits[channel]);
    if sample != white {
        atomicAdd(&counters[NEUTRALISED], 1u);
    }
    return white;
}

fn reconstructed_sample(sample: f32, x: u32, y: u32) -> f32 {
    let channel = bayer_channel(parameters.bayer_pattern, x, y);
    let level = detection_level(channel);
    if sample < level {
        return sample;
    }
    let target_x = x / 2u;
    let target_y = y / 2u;
    let target_cell = cell_at(target_x, target_y);
    var support_count = 0u;
    for (var other = 0u; other < 3u; other++) {
        if other != channel && is_usable(target_cell, other) && is_clean(target_cell, other) {
            support_count += 1u;
        }
    }
    var estimate = Maybe(0.0, false);
    if support_count != 0u {
        estimate = estimate_site(target_cell, channel, target_x, target_y);
    }
    if !estimate.ok {
        atomicAdd(&counters[FALLBACK], 1u);
        if support_count == 0u {
            atomicAdd(&counters[FULLY_UNSUPPORTED], 1u);
            return neutral_white(sample, channel);
        }
        return sample;
    }
    atomicAdd(&counters[RECONSTRUCTED], 1u);
    let bounded = min(estimate.value, MAXIMUM_ESTIMATE_MULTIPLIER * level);
    if bounded > sample {
        atomicAdd(&counters[CHANGED], 1u);
        return bounded;
    }
    return sample;
}

@compute @workgroup_size(8, 8, 1)
fn reconstruct(@builtin(global_invocation_id) invocation: vec3<u32>) {
    if invocation.x >= parameters.tile_extent_x || invocation.y >= parameters.tile_extent_y {
        return;
    }
    let x = parameters.tile_left + invocation.x;
    let y = parameters.tile_top + invocation.y;
    let sample = textureLoad(
        normalized_input,
        vec2<i32>(invocation.xy),
        i32(parameters.tile_layer),
        0,
    ).x;
    textureStore(
        reconstructed_output,
        vec2<i32>(invocation.xy),
        i32(parameters.tile_layer),
        vec4<f32>(reconstructed_sample(sample, x, y), 0.0, 0.0, 1.0),
    );
}
