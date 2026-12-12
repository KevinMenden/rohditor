//! The two representative pixel operations of the #366 spike, shared by the
//! Wasm guest and the native baseline so both run exactly the same code.

/// Halo the spatial operation needs on each side, in pixels.
pub const SPATIAL_MARGIN: usize = 4;

/// `margin = 0`: a luminance-preserving saturation change plus a filmic
/// shoulder with one `powf` per channel, typical of a color/tone plugin.
/// `params` = [saturation, gamma].
pub fn point(params: &[f32], input: &[f32], output: &mut [f32]) {
    let saturation = params[0];
    let gamma = params[1];
    for (src, dst) in input.chunks_exact(3).zip(output.chunks_exact_mut(3)) {
        let luma = 0.2627 * src[0] + 0.6780 * src[1] + 0.0593 * src[2];
        for channel in 0..3 {
            let saturated = luma + (src[channel] - luma) * saturation;
            let shoulder = saturated.max(0.0) / (1.0 + saturated.max(0.0));
            dst[channel] = shoulder.powf(gamma) + saturated.min(0.0);
        }
    }
}

/// `margin > 0`: unsharp mask with a separable 9-tap blur (`SPATIAL_MARGIN` = 4),
/// typical of a small local-contrast or sharpening plugin.
/// `params` = [amount]. `input` is padded by `margin` on every side.
pub fn spatial(
    params: &[f32],
    width: usize,
    height: usize,
    margin: usize,
    input: &[f32],
    output: &mut [f32],
) {
    const WEIGHTS: [f32; 9] = [
        0.0276, 0.0663, 0.1238, 0.1802, 0.2042, 0.1802, 0.1238, 0.0663, 0.0276,
    ];
    let amount = params[0];
    let padded_width = width + 2 * margin;
    let padded_height = height + 2 * margin;
    // Horizontal pass over every padded row, inner columns only.
    let mut horizontal = vec![0.0f32; padded_height * width * 3];
    for y in 0..padded_height {
        let row = &input[y * padded_width * 3..(y + 1) * padded_width * 3];
        let out = &mut horizontal[y * width * 3..(y + 1) * width * 3];
        for x in 0..width {
            let mut sum = [0.0f32; 3];
            for (tap, weight) in WEIGHTS.iter().enumerate() {
                let sx = (x + margin + tap).saturating_sub(4).min(padded_width - 1);
                for c in 0..3 {
                    sum[c] += weight * row[sx * 3 + c];
                }
            }
            out[x * 3..x * 3 + 3].copy_from_slice(&sum);
        }
    }
    // Vertical pass and unsharp mix.
    for y in 0..height {
        for x in 0..width {
            let mut blur = [0.0f32; 3];
            for (tap, weight) in WEIGHTS.iter().enumerate() {
                let sy = (y + margin + tap).saturating_sub(4).min(padded_height - 1);
                for c in 0..3 {
                    blur[c] += weight * horizontal[(sy * width + x) * 3 + c];
                }
            }
            let center = ((y + margin) * padded_width + x + margin) * 3;
            for c in 0..3 {
                let original = input[center + c];
                output[(y * width + x) * 3 + c] = original + amount * (original - blur[c]);
            }
        }
    }
}
