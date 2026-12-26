// Tiled convolution as an implicit GEMM: M = output pixels, N = output channels,
// K = taps x input channels. Prepended by conv_common.wgsl (parameters, bindings, epilogue)
// and by the tile constants BM, BN, BK, TM and TN from `kernels/mod.rs`.
//
// A workgroup computes BM pixels x BN output channels; each thread accumulates TM x TN of
// them in registers (TM and TN are multiples of 4). K is walked tap by tap, BK input
// channels at a time, so the pixel coordinates and padding test of a tap are computed once
// and no thread divides in the inner loop. Both operands are staged in workgroup memory as
// vec4s, so that a thread reads its 4 pixels or 4 channels with one load:
//   tile_a[k][m]: input channel c0 + k at the tap's offset from pixel m0 + m (0 in padding),
//   tile_b[k][n]: the weight of that input channel for output channel n0 + n.

const THREADS: u32 = (BM / TM) * (BN / TN);
// Loaders: a thread always stages the same pixel of tile_a and the same channel of tile_b,
// for every `THREADS / BM` (resp. `THREADS / BN`)-th row k.
const A_ROW_STEP: u32 = THREADS / BM;
const B_ROW_STEP: u32 = THREADS / BN;

var<workgroup> tile_a: array<vec4<f32>, BK * BM / 4u>;
var<workgroup> tile_b: array<vec4<f32>, BK * BN / 4u>;

@compute @workgroup_size(THREADS)
fn main(
    @builtin(workgroup_id) group: vec3<u32>,
    @builtin(local_invocation_index) thread: u32,
) {
    let pixels = p.out_height * p.out_width;
    let in_plane = p.in_height * p.in_width;
    let m0 = group.x * BM;
    let n0 = group.y * BN;

    // Loader role.
    let load_m = thread % BM;
    let pixel = m0 + load_m;
    let pixel_valid = pixel < pixels;
    let oy = i32(pixel / p.out_width);
    let ox = i32(pixel % p.out_width);
    let load_n = thread % BN;
    let out_channel_valid = n0 + load_n < p.out_channels;

    // Compute role: pixels tx * TM .. + TM, output channels ty * TN .. + TN.
    let tx = thread % (BM / TM);
    let ty = thread / (BM / TM);
    var acc: array<vec4<f32>, TM * TN / 4u>; // [pixel][channel / 4]
    for (var i = 0u; i < TM * TN / 4u; i++) {
        acc[i] = vec4(0.0);
    }

    let taps = p.kernel_height * p.kernel_width;
    for (var tap = 0u; tap < taps; tap++) {
        let iy = oy + i32((tap / p.kernel_width) * p.dilation_y) - i32(p.pad_top);
        let ix = ox + i32((tap % p.kernel_width) * p.dilation_x) - i32(p.pad_left);
        let inside = pixel_valid && iy >= 0 && iy < i32(p.in_height) && ix >= 0
            && ix < i32(p.in_width);
        let src_base = p.in_offset + u32(iy) * p.in_width + u32(ix);
        let weight_base = tap * p.in_channels * p.out_channels + n0 + load_n;
        for (var c0 = 0u; c0 < p.in_channels; c0 += BK) {
            for (var k = thread / BM; k < BK; k += A_ROW_STEP) {
                var value = 0.0;
                if inside && c0 + k < p.in_channels {
                    value = src[src_base + (c0 + k) * in_plane];
                }
                tile_a[(k * BM + load_m) / 4u][load_m % 4u] = value;
            }
            for (var k = thread / BN; k < BK; k += B_ROW_STEP) {
                var value = 0.0;
                if out_channel_valid && c0 + k < p.in_channels {
                    value = weights[weight_base + (c0 + k) * p.out_channels];
                }
                tile_b[(k * BN + load_n) / 4u][load_n % 4u] = value;
            }
            workgroupBarrier();
            for (var k = 0u; k < BK; k++) {
                var b: array<vec4<f32>, TN / 4u>;
                for (var j = 0u; j < TN / 4u; j++) {
                    b[j] = tile_b[(k * BN + ty * TN) / 4u + j];
                }
                for (var i4 = 0u; i4 < TM / 4u; i4++) {
                    let a = tile_a[(k * BM + tx * TM) / 4u + i4];
                    for (var j = 0u; j < TN / 4u; j++) {
                        let row = (4u * i4) * (TN / 4u) + j;
                        acc[row] = fma(vec4(a.x), b[j], acc[row]);
                        acc[row + TN / 4u] = fma(vec4(a.y), b[j], acc[row + TN / 4u]);
                        acc[row + 2u * TN / 4u] = fma(vec4(a.z), b[j], acc[row + 2u * TN / 4u]);
                        acc[row + 3u * TN / 4u] = fma(vec4(a.w), b[j], acc[row + 3u * TN / 4u]);
                    }
                }
            }
            workgroupBarrier();
        }
    }

    for (var i = 0u; i < TM; i++) {
        let m = m0 + tx * TM + i;
        if m >= pixels {
            continue;
        }
        for (var j = 0u; j < TN; j++) {
            let n = n0 + ty * TN + j;
            if n < p.out_channels {
                store(m, n, acc[i * (TN / 4u) + j / 4u][j % 4u]);
            }
        }
    }
}
