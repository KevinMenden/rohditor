//! Running the plugin chain on a smaller copy of the frame, for a preview while dragging.
//!
//! Only the chain is reduced: the frame keeps its size, so every later stage, the display and
//! overlays work as in the exact render. The picture is softer until the exact one replaces it.

use rayon::prelude::*;
use rohditor_image::LinearRgbImage;

use crate::resample::resize_area_borrowed_cancellable;
use crate::{AreaReductionPlan, CancellationToken, PipelineError};

/// How much smaller each edge gets: a quarter of the pixels, which is what a plugin's time
/// depends on.
const EDGE_DIVISOR: usize = 2;

/// Run `chain` on a reduced copy of `image` and write its result back at full size.
pub(super) fn run_reduced(
    image: &mut LinearRgbImage<f32>,
    cancellation: &CancellationToken,
    chain: impl FnOnce(&mut LinearRgbImage<f32>) -> Result<(), PipelineError>,
) -> Result<(), PipelineError> {
    let mut reduced = reduce(image, cancellation)?;
    chain(&mut reduced)?;
    enlarge_into(image, &reduced, cancellation)
}

/// The smaller copy of `image` the chain runs on.
pub(super) fn reduce(
    image: &LinearRgbImage<f32>,
    cancellation: &CancellationToken,
) -> Result<LinearRgbImage<f32>, PipelineError> {
    let (width, height) = (image.width(), image.height());
    let plan = AreaReductionPlan::new(
        width,
        height,
        width.div_ceil(EDGE_DIVISOR),
        height.div_ceil(EDGE_DIVISOR),
    )?;
    resize_area_borrowed_cancellable(image, &plan, cancellation)
}

/// The two source samples around a destination sample, and the weight of the second.
#[derive(Clone, Copy)]
struct Tap {
    first: usize,
    second: usize,
    weight: f32,
}

/// Bilinear taps along one axis, with pixel centers aligned and edges clamped.
fn axis_taps(source: usize, target: usize) -> Vec<Tap> {
    let scale = source as f64 / target as f64;
    (0..target)
        .map(|index| {
            let position = ((index as f64 + 0.5) * scale - 0.5).clamp(0.0, (source - 1) as f64);
            let first = position.floor() as usize;
            Tap {
                first,
                second: (first + 1).min(source - 1),
                weight: (position - first as f64) as f32,
            }
        })
        .collect()
}

/// Overwrite the pixels of `image` with `reduced` enlarged to its size. Row padding stays.
pub(super) fn enlarge_into(
    image: &mut LinearRgbImage<f32>,
    reduced: &LinearRgbImage<f32>,
    cancellation: &CancellationToken,
) -> Result<(), PipelineError> {
    let columns = axis_taps(reduced.width(), image.width());
    let rows = axis_taps(reduced.height(), image.height());
    let source_row = |y: usize| {
        let start = y * reduced.row_stride();
        &reduced.data()[start..start + reduced.width() * 3]
    };
    let row_samples = image.width() * 3;
    let stride = image.row_stride();
    image
        .data_mut()
        .par_chunks_mut(stride)
        .zip(&rows)
        .try_for_each_init(
            || vec![0.0; reduced.width() * 3],
            |blended, (target, row)| {
                cancellation.checkpoint()?;
                // Blend the two rows first, so each pixel only blends its two columns.
                let (above, below) = (source_row(row.first), source_row(row.second));
                for ((value, &above), &below) in blended.iter_mut().zip(above).zip(below) {
                    *value = above + (below - above) * row.weight;
                }
                let pixels = target[..row_samples].as_chunks_mut::<3>().0;
                for (pixel, column) in pixels.iter_mut().zip(&columns) {
                    for (channel, value) in pixel.iter_mut().enumerate() {
                        let left = blended[column.first * 3 + channel];
                        let right = blended[column.second * 3 + channel];
                        *value = left + (right - left) * column.weight;
                    }
                }
                Ok(())
            },
        )
}
