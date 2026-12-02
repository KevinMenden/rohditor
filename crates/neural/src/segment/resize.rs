//! Bilinear resizing of single float planes, with pixel centres at half
//! coordinates (the convention of PIL and of the training pipeline's
//! `BILINEAR`). Downscaling is not low-pass filtered: the proxy a segmenter
//! sees is already close to the network's input size.

/// One output sample: the two source samples it blends and the weight of the
/// second.
#[derive(Clone, Copy)]
struct Tap {
    low: usize,
    high: usize,
    weight: f32,
}

fn taps(source: usize, target: usize) -> Vec<Tap> {
    let scale = source as f32 / target as f32;
    (0..target)
        .map(|index| {
            let position = ((index as f32 + 0.5) * scale - 0.5).clamp(0.0, (source - 1) as f32);
            let low = position.floor() as usize;
            Tap {
                low,
                high: (low + 1).min(source - 1),
                weight: position - low as f32,
            }
        })
        .collect()
}

/// Resize `plane` (`source_width * source_height` values, row-major) to
/// `target_width * target_height`. All dimensions must be non-zero and the
/// plane must have the stated length.
pub(super) fn resize_plane(
    plane: &[f32],
    (source_width, source_height): (usize, usize),
    (target_width, target_height): (usize, usize),
) -> Vec<f32> {
    debug_assert_eq!(plane.len(), source_width * source_height);
    let columns = taps(source_width, target_width);
    let rows = taps(source_height, target_height);
    let mut output = Vec::with_capacity(target_width * target_height);
    for row in &rows {
        let upper = &plane[row.low * source_width..(row.low + 1) * source_width];
        let lower = &plane[row.high * source_width..(row.high + 1) * source_width];
        output.extend(columns.iter().map(|column| {
            let blend = |line: &[f32]| {
                line[column.low] + (line[column.high] - line[column.low]) * column.weight
            };
            blend(upper) + (blend(lower) - blend(upper)) * row.weight
        }));
    }
    output
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_same_size_is_the_identity() {
        let plane: Vec<f32> = (0..12).map(|v| v as f32).collect();
        assert_eq!(resize_plane(&plane, (4, 3), (4, 3)), plane);
    }

    #[test]
    fn upscaling_interpolates_and_clamps_at_the_edges() {
        // Two samples to four: edges repeat, the middle blends.
        let up = resize_plane(&[0.0, 1.0], (2, 1), (4, 1));
        assert_eq!(up, vec![0.0, 0.25, 0.75, 1.0]);
    }

    #[test]
    fn rows_and_columns_are_resized_independently() {
        // An asymmetric ramp that varies along y only stays constant along x.
        let plane = [0.0, 0.0, 0.0, 2.0, 2.0, 2.0];
        let out = resize_plane(&plane, (3, 2), (2, 4));
        assert_eq!(out.len(), 8);
        for row in out.chunks(2) {
            assert_eq!(row[0], row[1]);
        }
        assert_eq!(out[0], 0.0);
        assert_eq!(out[6], 2.0);
        assert!(out[2] > 0.0 && out[2] < out[4]);
    }
}
