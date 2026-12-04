//! Raster masks: a stored alpha map, resampled to the frame with bilinear interpolation.

use rohditor_edit::RasterMask;

use crate::{MaskError, MaskFrame};

/// A [`RasterMask`] stretched over one frame.
///
/// # Maths
///
/// The map covers the whole frame, so frame pixel `(x, y)` (centre `x + 0.5`) lies at map
/// position `(x + 0.5) * map_width / frame_width - 0.5` in map-pixel units, where integer
/// positions are map pixel centres. The alpha is the bilinear mix of the four surrounding map
/// pixels, with positions outside the map clamped to its edge, divided by 255. A map of the
/// frame's own size is therefore returned unchanged, and the same map gives the same mask at
/// any frame size.
#[derive(Debug, Clone)]
pub(crate) struct PreparedRaster {
    map: RasterMask,
    /// Map pixels per frame pixel vertically.
    scale_y: f32,
    /// The map columns and weight of every frame column, so rows do not redo the position maths.
    columns: Vec<Taps>,
}

/// Two neighbouring map pixels and the weight of the second.
#[derive(Debug, Clone, Copy)]
struct Taps {
    first: u32,
    second: u32,
    weight: f32,
}

impl PreparedRaster {
    pub(crate) fn prepare(raster: &RasterMask, frame: MaskFrame) -> Result<Self, MaskError> {
        let expected = raster.width as usize * raster.height as usize;
        if raster.width == 0 || raster.height == 0 || raster.alpha.len() != expected {
            return Err(MaskError::Degenerate {
                shape: "raster",
                reason: "the map size does not match its data",
            });
        }
        let scale_x = raster.width as f32 / frame.width as f32;
        Ok(Self {
            map: raster.clone(),
            scale_y: raster.height as f32 / frame.height as f32,
            columns: (0..frame.width)
                .map(|x| taps((x as f32 + 0.5) * scale_x - 0.5, raster.width as usize))
                .collect(),
        })
    }

    /// Writes the alpha for pixels `x_start..x_start + out.len()` of row `y` into `out`.
    pub(crate) fn evaluate_row(&self, y: usize, x_start: usize, out: &mut [f32]) {
        let width = self.map.width as usize;
        let rows = taps(
            (y as f32 + 0.5) * self.scale_y - 0.5,
            self.map.height as usize,
        );
        let row = |index: u32| {
            let start = index as usize * width;
            &self.map.alpha[start..start + width]
        };
        let (top, bottom) = (row(rows.first), row(rows.second));
        // `zip` would silently leave the tail of `out` stale for a span past the frame.
        debug_assert!(
            x_start + out.len() <= self.columns.len(),
            "columns {x_start}.. + {} reach past the frame width {}",
            out.len(),
            self.columns.len()
        );
        for (alpha, columns) in out.iter_mut().zip(&self.columns[x_start..]) {
            let (a, b) = (columns.first as usize, columns.second as usize);
            let upper = lerp(f32::from(top[a]), f32::from(top[b]), columns.weight);
            let lower = lerp(f32::from(bottom[a]), f32::from(bottom[b]), columns.weight);
            *alpha = lerp(upper, lower, rows.weight) / 255.0;
        }
    }
}

/// The two map pixels (clamped to `0..len`) around `position`.
#[inline]
fn taps(position: f32, len: usize) -> Taps {
    let last = (len - 1) as f32;
    let position = position.clamp(0.0, last);
    let first = position.floor();
    Taps {
        first: first as u32,
        second: (first as u32 + 1).min(len as u32 - 1),
        weight: position - first,
    }
}

#[inline]
fn lerp(a: f32, b: f32, t: f32) -> f32 {
    a + (b - a) * t
}

#[cfg(test)]
mod tests {
    use super::*;

    fn frame(width: usize, height: usize) -> MaskFrame {
        MaskFrame { width, height }
    }

    fn evaluate(raster: &RasterMask, frame: MaskFrame) -> Vec<Vec<f32>> {
        let prepared = PreparedRaster::prepare(raster, frame).expect("test fixture");
        (0..frame.height)
            .map(|y| {
                let mut row = vec![0.0; frame.width];
                prepared.evaluate_row(y, 0, &mut row);
                row
            })
            .collect()
    }

    #[test]
    fn a_map_of_the_frames_size_is_reproduced_exactly() {
        let raster = RasterMask::new(3, 2, vec![0, 51, 102, 153, 204, 255]).expect("fixture");
        let rows = evaluate(&raster, frame(3, 2));
        assert_eq!(rows[0], [0.0, 0.2, 0.4]);
        assert_eq!(rows[1], [0.6, 0.8, 1.0]);
    }

    #[test]
    fn a_larger_frame_interpolates_between_map_pixels_and_clamps_at_the_edge() {
        // Two map pixels, 0 and 255, over a 4 pixel wide frame: centres of the frame pixels
        // fall at map positions -0.25, 0.25, 0.75, 1.25.
        let raster = RasterMask::new(2, 1, vec![0, 255]).expect("fixture");
        let row = &evaluate(&raster, frame(4, 1))[0];
        let expected = [0.0, 0.25, 0.75, 1.0];
        for (got, want) in row.iter().zip(expected) {
            assert!((got - want).abs() < 1e-6, "{row:?}");
        }
    }

    #[test]
    fn a_partial_row_matches_the_same_part_of_a_full_row() {
        let raster = RasterMask::new(3, 2, vec![10, 200, 30, 90, 255, 0]).expect("fixture");
        let size = frame(7, 5);
        let full = evaluate(&raster, size);
        let prepared = PreparedRaster::prepare(&raster, size).expect("fixture");
        let mut part = [0.0; 3];
        prepared.evaluate_row(3, 2, &mut part);
        assert_eq!(part, full[3][2..5]);
    }

    #[test]
    fn rejects_data_that_does_not_fit_the_map() {
        let mut raster = RasterMask::new(2, 2, vec![0; 4]).expect("fixture");
        raster.width = 3;
        assert!(PreparedRaster::prepare(&raster, frame(4, 4)).is_err());
    }
}
