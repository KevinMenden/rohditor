//! Interpolating samplers shared by the geometry stages (optics, orientation, crop).
//!
//! Coordinates are pixel centres: the centre of pixel `(x, y)` is the point `(x, y)`.

/// Catmull-Rom cubic interpolation weight, a cubic convolution kernel with a fixed tension
/// of -0.5. Zero at every nonzero integer distance and one at zero, so it interpolates.
#[inline]
#[must_use]
pub fn catmull_rom_weight(distance: f32) -> f32 {
    let absolute = distance.abs();
    if absolute <= 1.0 {
        1.5 * absolute * absolute * absolute - 2.5 * absolute * absolute + 1.0
    } else if absolute < 2.0 {
        -0.5 * absolute * absolute * absolute + 2.5 * absolute * absolute - 4.0 * absolute + 2.0
    } else {
        0.0
    }
}

/// The pixel nearest to `point`, clamped into a `width`×`height` image.
#[inline]
#[must_use]
pub fn nearest_pixel(point: (f64, f64), width: usize, height: usize) -> (usize, usize) {
    let clamp = |value: f64, size: usize| value.round().clamp(0.0, (size - 1) as f64) as usize;
    (clamp(point.0, width), clamp(point.1, height))
}

/// Catmull-Rom sample of an interleaved RGB image at `point`.
///
/// A point on a pixel centre returns that pixel unchanged, so integer maps (orientation and
/// crop) reproduce a plain gather bit for bit. Elsewhere the 4×4 kernel reads pixels clamped
/// at the image border; the crop never reaches outside the source, so only the kernel's
/// footprint can.
#[inline]
#[must_use]
pub fn sample_rgb(
    data: &[f32],
    row_stride: usize,
    width: usize,
    height: usize,
    point: (f64, f64),
) -> [f32; 3] {
    let pixel = |x: usize, y: usize| {
        let start = y * row_stride + x * 3;
        [data[start], data[start + 1], data[start + 2]]
    };
    let (floor_x, floor_y) = (point.0.floor(), point.1.floor());
    if floor_x == point.0 && floor_y == point.1 {
        let (x, y) = nearest_pixel(point, width, height);
        return pixel(x, y);
    }
    let weights = |fraction: f64| {
        let fraction = fraction as f32;
        [-1.0_f32, 0.0, 1.0, 2.0].map(|offset| catmull_rom_weight(fraction - offset))
    };
    let (weights_x, weights_y) = (weights(point.0 - floor_x), weights(point.1 - floor_y));
    let tap = |base: f64, offset: usize, size: usize| {
        (base + offset as f64 - 1.0).clamp(0.0, (size - 1) as f64) as usize
    };
    let mut sum = [0.0_f32; 3];
    for (row, weight_y) in weights_y.into_iter().enumerate() {
        let y = tap(floor_y, row, height);
        let mut row_sum = [0.0_f32; 3];
        for (column, weight_x) in weights_x.into_iter().enumerate() {
            let value = pixel(tap(floor_x, column, width), y);
            for channel in 0..3 {
                row_sum[channel] += value[channel] * weight_x;
            }
        }
        for channel in 0..3 {
            sum[channel] += row_sum[channel] * weight_y;
        }
    }
    sum
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A 4×3 image whose pixel `(x, y)` is `[x, y, 10x + y]`.
    fn ramp() -> Vec<f32> {
        (0..3)
            .flat_map(|y| (0..4).flat_map(move |x| [x as f32, y as f32, (10 * x + y) as f32]))
            .collect()
    }

    #[test]
    fn pixel_centres_return_the_pixel_exactly() {
        let data = ramp();
        for y in 0..3 {
            for x in 0..4 {
                assert_eq!(
                    sample_rgb(&data, 12, 4, 3, (x as f64, y as f64)),
                    [x as f32, y as f32, (10 * x + y) as f32]
                );
            }
        }
    }

    #[test]
    fn a_linear_ramp_interpolates_linearly_away_from_the_border() {
        let data = ramp();
        // Catmull-Rom reproduces linear functions where its footprint stays inside.
        let [x, y, z] = sample_rgb(&data, 12, 4, 3, (1.25, 1.0));
        assert!((x - 1.25).abs() < 1e-6 && y == 1.0 && (z - 13.5).abs() < 1e-5);
        let [_, y, _] = sample_rgb(&data, 12, 4, 3, (1.0, 0.5));
        // Clamping at the top border bends the ramp slightly; it stays between the rows.
        assert!((0.0..=1.0).contains(&y), "{y}");
    }

    #[test]
    fn nearest_pixel_rounds_and_clamps() {
        assert_eq!(nearest_pixel((1.4, 1.6), 4, 3), (1, 2));
        assert_eq!(nearest_pixel((-3.0, 9.0), 4, 3), (0, 2));
    }
}
