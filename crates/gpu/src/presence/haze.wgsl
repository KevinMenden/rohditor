// From the mean colors of the haze grid to the atmospheric light and the transmission: the
// dark channel prior of rohditor-detail `presence/dehaze.rs` on the GPU, so that a preview
// render never waits for a readback.
//
// The atmospheric light is the mean of the cells whose darkest channel is highest. Their
// threshold is found exactly, one byte of its bit pattern per round from the top: a histogram of
// that byte, then a walk from its largest value. Non-negative floats sort like their bits.

const RADIX_ROUNDS: u32 = 4u;
const AIRLIGHT_FLOOR: f32 = 0.05;
const KEPT_HAZE: f32 = 0.05;
const PATCH_RADIUS: i32 = 2;
const GUIDE_RADIUS: i32 = 4;
const GUIDE_EPSILON: f32 = 1.0e-3;
const LUMINANCE: vec3<f32> = vec3<f32>(0.2627, 0.6780, 0.0593);

struct HazeState {
    size: vec2<u32>,
    // Cells still to be passed on the way down to the threshold.
    remaining: u32,
    round: u32,
    // The bits of the threshold found so far.
    threshold: u32,
    airlight: vec3<f32>,
    // Room for the longest grid edge.
    row_sums: array<vec4<f32>, 320>,
    histogram: array<atomic<u32>, 256>,
};

@group(0) @binding(0) var<storage, read> means: array<vec4<f32>>;
@group(0) @binding(1) var<storage, read_write> state: HazeState;
// Guide and rough transmission of every cell, then the unsmoothed (a, b) of every cell.
@group(0) @binding(2) var<storage, read_write> work: array<vec2<f32>>;
@group(0) @binding(3) var haze_grid: texture_storage_2d<rgba32float, write>;

fn cell_index(cell: vec2<u32>) -> u32 {
    return cell.y * state.size.x + cell.x;
}

fn outside(cell: vec2<u32>) -> bool {
    return cell.x >= state.size.x || cell.y >= state.size.y;
}

fn darkest_bits(cell: vec2<u32>) -> u32 {
    let mean = means[cell_index(cell)];
    return bitcast<u32>(min(mean.r, min(mean.g, mean.b)));
}

@compute @workgroup_size(8, 8, 1)
fn count_bytes(@builtin(global_invocation_id) invocation: vec3<u32>) {
    if outside(invocation.xy) {
        return;
    }
    let bits = darkest_bits(invocation.xy);
    let shift = 8u * (RADIX_ROUNDS - 1u - state.round);
    if state.round == 0u || (bits >> (shift + 8u)) == state.threshold {
        atomicAdd(&state.histogram[(bits >> shift) & 255u], 1u);
    }
}

@compute @workgroup_size(1)
fn pick_byte() {
    var picked = 0u;
    var found = false;
    for (var step = 0u; step < 256u; step += 1u) {
        let byte = 255u - step;
        let count = atomicExchange(&state.histogram[byte], 0u);
        if found {
            continue;
        }
        if count >= state.remaining {
            picked = byte;
            found = true;
        } else {
            state.remaining -= count;
        }
    }
    state.threshold = (state.threshold << 8u) | picked;
    state.round += 1u;
}

@compute @workgroup_size(16)
fn sum_brightest(@builtin(global_invocation_id) invocation: vec3<u32>) {
    let y = invocation.x;
    if y >= state.size.y {
        return;
    }
    var sum = vec4<f32>(0.0);
    for (var x = 0u; x < state.size.x; x += 1u) {
        let cell = vec2<u32>(x, y);
        if darkest_bits(cell) >= state.threshold {
            sum += vec4<f32>(means[cell_index(cell)].rgb, 1.0);
        }
    }
    state.row_sums[y] = sum;
}

@compute @workgroup_size(1)
fn average_brightest() {
    var sum = vec4<f32>(0.0);
    for (var y = 0u; y < state.size.y; y += 1u) {
        sum += state.row_sums[y];
    }
    state.airlight = max(sum.rgb / sum.a, vec3<f32>(AIRLIGHT_FLOOR));
}

// The guide (encoded luma) and the transmission of the darkest relative value in a patch.
@compute @workgroup_size(8, 8, 1)
fn estimate_transmission(@builtin(global_invocation_id) invocation: vec3<u32>) {
    if outside(invocation.xy) {
        return;
    }
    let cell = vec2<i32>(invocation.xy);
    let first = max(cell - vec2<i32>(PATCH_RADIUS), vec2<i32>(0));
    let last = min(cell + vec2<i32>(PATCH_RADIUS), vec2<i32>(state.size) - vec2<i32>(1));
    var dark = 3.402823e38;
    for (var y = first.y; y <= last.y; y += 1) {
        for (var x = first.x; x <= last.x; x += 1) {
            let relative = means[cell_index(vec2<u32>(vec2<i32>(x, y)))].rgb / state.airlight;
            dark = min(dark, min(relative.r, min(relative.g, relative.b)));
        }
    }
    let index = cell_index(invocation.xy);
    let luma = dot(means[index].rgb, LUMINANCE);
    work[index] = vec2<f32>(
        sqrt(max(luma, 0.0) + 1.0e-4),
        clamp(1.0 - (1.0 - KEPT_HAZE) * dark, 0.0, 1.0),
    );
}

// Symmetric reflection with the edge cell repeated, like rohditor-detail's `mirror`.
fn mirrored(index: i32, length: u32) -> u32 {
    let period = 2 * i32(length);
    let folded = ((index % period) + period) % period;
    return u32(select(folded, period - 1 - folded, folded >= i32(length)));
}

fn window_cell(cell: vec2<u32>, offset: vec2<i32>) -> u32 {
    return cell_index(vec2<u32>(
        mirrored(i32(cell.x) + offset.x, state.size.x),
        mirrored(i32(cell.y) + offset.y, state.size.y),
    ));
}

const WINDOW_CELLS: f32 = f32((2 * GUIDE_RADIUS + 1) * (2 * GUIDE_RADIUS + 1));

@compute @workgroup_size(8, 8, 1)
fn fit_transmission(@builtin(global_invocation_id) invocation: vec3<u32>) {
    if outside(invocation.xy) {
        return;
    }
    // Sums of guide, transmission, guide squared and guide times transmission.
    var sum = vec4<f32>(0.0);
    for (var y = -GUIDE_RADIUS; y <= GUIDE_RADIUS; y += 1) {
        for (var x = -GUIDE_RADIUS; x <= GUIDE_RADIUS; x += 1) {
            let value = work[window_cell(invocation.xy, vec2<i32>(x, y))];
            sum += vec4<f32>(value, value.x * value.x, value.x * value.y);
        }
    }
    let mean = sum / WINDOW_CELLS;
    let variance = max(mean.z - mean.x * mean.x, 0.0);
    let a = (mean.w - mean.x * mean.y) / (variance + GUIDE_EPSILON);
    let cells = state.size.x * state.size.y;
    work[cells + cell_index(invocation.xy)] = vec2<f32>(a, mean.y - a * mean.x);
}

@compute @workgroup_size(8, 8, 1)
fn write_haze_grid(@builtin(global_invocation_id) invocation: vec3<u32>) {
    if outside(invocation.xy) {
        return;
    }
    let cells = state.size.x * state.size.y;
    var sum = vec2<f32>(0.0);
    for (var y = -GUIDE_RADIUS; y <= GUIDE_RADIUS; y += 1) {
        for (var x = -GUIDE_RADIUS; x <= GUIDE_RADIUS; x += 1) {
            sum += work[cells + window_cell(invocation.xy, vec2<i32>(x, y))];
        }
    }
    textureStore(haze_grid, invocation.xy, vec4<f32>(sum / WINDOW_CELLS, 0.0, 0.0));
    if all(invocation.xy == vec2<u32>(0u)) {
        textureStore(haze_grid, vec2<u32>(0u, state.size.y), vec4<f32>(state.airlight, 0.0));
    }
}
