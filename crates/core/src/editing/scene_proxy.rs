//! The small **Scene-linear** picture a command plugin measures a photo on.

use rohditor_image::{LinearRgbImage, Orientation, OrientationMap};

use super::mask_proxy::reduce_base;
use crate::{CancellationToken, PipelineError};

/// `base`, the linear image as it enters the adjustment stage, reduced by area to at most
/// `long_edge` pixels on its long edge (never enlarged) and turned upright.
///
/// It stays in the **Working space** and carries the recipe's white balance and raw settings, but
/// no exposure or later adjustment, so what is measured on it does not depend on them.
///
/// # Errors
/// [`PipelineError::Cancelled`] when `cancellation` fires, or an allocation or dimension error.
pub fn render_scene_proxy(
    base: &LinearRgbImage<f32>,
    source_orientation: Orientation,
    long_edge: usize,
    cancellation: &CancellationToken,
) -> Result<LinearRgbImage<f32>, PipelineError> {
    let reduced = reduce_base(base, long_edge, cancellation)?;
    cancellation.checkpoint()?;
    let orientation = OrientationMap::new(reduced.width(), reduced.height(), source_orientation)?;
    let (width, height) = orientation.output_dimensions();
    let mut upright = Vec::with_capacity(width * height * 3);
    for y in 0..height {
        for x in 0..width {
            let (source_x, source_y) = orientation.source_coordinate_in_bounds(x, y);
            let start = source_y * reduced.row_stride() + source_x * 3;
            upright.extend_from_slice(&reduced.data()[start..start + 3]);
        }
    }
    Ok(LinearRgbImage::new(
        width,
        height,
        width * 3,
        reduced.space(),
        upright,
    )?)
}

#[cfg(test)]
mod tests {
    // Tests unwrap freely; a failure panics with a useful backtrace anyway.
    #![allow(clippy::unwrap_used)]

    use rohditor_image::LinearRgbSpace;

    use super::*;

    /// 4 x 2, with every pixel's red its column and green its row.
    fn base() -> LinearRgbImage<f32> {
        let data = (0..2)
            .flat_map(|y| (0..4).flat_map(move |x| [x as f32, y as f32, -3.0]))
            .collect();
        LinearRgbImage::new(4, 2, 12, LinearRgbSpace::Rec2020D65, data).unwrap()
    }

    #[test]
    fn it_is_reduced_upright_and_unclipped() {
        let live = CancellationToken::default();
        let same = render_scene_proxy(&base(), Orientation::Normal, 1024, &live).unwrap();
        assert_eq!(same, base(), "never enlarged");

        // A quarter turn clockwise: the bottom left pixel is the first one, the top left follows.
        let turned = render_scene_proxy(&base(), Orientation::Rotate90, 4, &live).unwrap();
        assert_eq!((turned.width(), turned.height()), (2, 4));
        assert_eq!(turned.data()[..6], [0.0, 1.0, -3.0, 0.0, 0.0, -3.0]);

        let small = render_scene_proxy(&base(), Orientation::Normal, 2, &live).unwrap();
        assert_eq!((small.width(), small.height()), (2, 1));
        assert_eq!(small.data(), [0.5, 0.5, -3.0, 2.5, 0.5, -3.0]);
    }

    #[test]
    fn it_stops_when_cancelled() {
        let cancelled = CancellationToken::default();
        cancelled.cancel();
        let result = render_scene_proxy(&base(), Orientation::Normal, 2, &cancelled);
        assert!(matches!(result, Err(PipelineError::Cancelled)));
    }
}
