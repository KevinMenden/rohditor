//! Runs a source-resolution filter strip by strip, so its scratch does not grow with the photo.
//!
//! A filter whose output pixel depends on source pixels at most `halo` rows away gives the same
//! result on a window of the image as on the whole of it, for every row at least `halo` rows from
//! a cut. Each strip is therefore filtered in a window that reaches `halo` rows further on both
//! sides, and only the strip itself is written back. The output is bit-identical to one run over
//! the whole image.

use std::mem::size_of;

use rohditor_image::LinearRgbImage;

use crate::PipelineError;
use crate::base_render::dimension_overflow;

/// Scratch up to which a filter runs over the whole image at once, which is up to a third faster
/// than strips, if the working-set limit leaves that much.
const WHOLE_IMAGE_SCRATCH_BYTES: usize = 1_024 * 1_024 * 1_024;
/// Scratch of a filter that runs in strips. It leaves room for the image of a 61 MP photo, while
/// strips stay thick enough that filtering their halos twice costs little.
const STRIP_SCRATCH_BYTES: usize = 512 * 1_024 * 1_024;

/// How a filter runs over an image: at once, or in strips of whole rows.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct StripPlan {
    /// Rows each strip writes; the image height when it runs at once.
    rows: usize,
    halo: usize,
    scratch_bytes: usize,
}

impl StripPlan {
    /// `available` are the bytes the working-set limit leaves next to the live buffers: less
    /// memory means strips earlier, and thinner ones. `filter_scratch` gives the bytes the filter
    /// allocates for an image of that many rows (`None` on overflow).
    pub(super) fn new(
        width: usize,
        height: usize,
        halo: usize,
        available: usize,
        filter_scratch: impl Fn(usize) -> Option<usize>,
    ) -> Result<Self, PipelineError> {
        Self::with_limits(
            width,
            height,
            halo,
            filter_scratch,
            WHOLE_IMAGE_SCRATCH_BYTES.min(available),
            STRIP_SCRATCH_BYTES.min(available),
        )
    }

    fn with_limits(
        width: usize,
        height: usize,
        halo: usize,
        filter_scratch: impl Fn(usize) -> Option<usize>,
        whole_limit: usize,
        strip_limit: usize,
    ) -> Result<Self, PipelineError> {
        let overflow = || dimension_overflow(width, height);
        let whole = Self {
            rows: height,
            halo,
            scratch_bytes: filter_scratch(height).ok_or_else(overflow)?,
        };
        if whole.scratch_bytes <= whole_limit {
            return Ok(whole);
        }
        // Next to the filter's own scratch, a strip needs its window and the kept halo rows.
        let row_bytes = width
            .checked_mul(3 * size_of::<f32>())
            .ok_or_else(overflow)?;
        let strip_scratch = |rows: usize| {
            let window = rows.checked_add(halo.checked_mul(2)?)?;
            filter_scratch(window)?.checked_add(row_bytes.checked_mul(window.checked_add(halo)?)?)
        };
        // The filters' scratch is proportional to the rows, up to a small constant.
        let per_row = filter_scratch(1)
            .and_then(|bytes| bytes.checked_add(row_bytes))
            .ok_or_else(overflow)?;
        // Extremely wide images go over the limit rather than spend all their time on halos.
        let rows = (strip_limit / per_row)
            .saturating_sub(3 * halo)
            .max(halo)
            .max(1);
        if rows >= height {
            return Ok(whole);
        }
        Ok(Self {
            rows,
            halo,
            scratch_bytes: strip_scratch(rows).ok_or_else(overflow)?,
        })
    }

    /// The same work cut into strips of `rows`, whatever the budget.
    #[cfg(test)]
    pub(super) const fn in_strips_of(self, rows: usize) -> Self {
        Self { rows, ..self }
    }

    /// Bytes alive next to the image while the filter runs.
    pub(super) const fn scratch_bytes(&self) -> usize {
        self.scratch_bytes
    }

    /// Filter `image` in place. `filter` gets a window and the row of the image it starts at.
    pub(super) fn run(
        &self,
        image: &mut LinearRgbImage<f32>,
        mut filter: impl FnMut(&mut LinearRgbImage<f32>, usize) -> Result<(), PipelineError>,
    ) -> Result<(), PipelineError> {
        let (width, height, stride) = (image.width(), image.height(), image.row_stride());
        if self.rows >= height {
            return filter(image, 0);
        }
        let samples = width * 3;
        // Source rows just above the strip, which the previous strip already overwrote.
        let mut above: Vec<f32> = Vec::new();
        let mut buffer: Vec<f32> = Vec::new();
        for start in (0..height).step_by(self.rows) {
            let end = (start + self.rows).min(height);
            let window_start = start.saturating_sub(self.halo);
            let window_end = (end + self.halo).min(height);
            let window_rows = window_end - window_start;

            buffer.clear();
            buffer.reserve_exact(window_rows * samples);
            buffer.extend_from_slice(&above);
            for y in start..window_end {
                buffer.extend_from_slice(&image.data()[y * stride..][..samples]);
            }
            let next_window_start = end.saturating_sub(self.halo);
            above.clear();
            above.extend_from_slice(
                &buffer
                    [(next_window_start - window_start) * samples..(end - window_start) * samples],
            );

            let mut window =
                LinearRgbImage::new(width, window_rows, samples, image.space(), buffer)?;
            filter(&mut window, window_start)?;
            for y in start..end {
                image.data_mut()[y * stride..][..samples]
                    .copy_from_slice(&window.data()[(y - window_start) * samples..][..samples]);
            }
            buffer = window.into_data();
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use rohditor_image::LinearRgbSpace;

    use super::*;

    const PIXEL_SCRATCH: usize = 24;

    fn image(width: usize, height: usize, padding: usize) -> LinearRgbImage<f32> {
        let stride = width * 3 + padding;
        let data = (0..stride * height)
            .map(|i| ((i * 7_919) % 1_009) as f32 / 1_009.0)
            .collect();
        LinearRgbImage::new(width, height, stride, LinearRgbSpace::CameraNative, data)
            .expect("image")
    }

    /// Sums the rows up to `reach` away, mirrored at the borders.
    fn sum_rows(image: &mut LinearRgbImage<f32>, reach: usize) {
        let source = image.clone();
        let (height, stride) = (image.height() as isize, image.row_stride());
        for y in 0..height {
            for i in 0..image.width() * 3 {
                image.data_mut()[y as usize * stride + i] = (-(reach as isize)..=reach as isize)
                    .map(|offset| {
                        let row = (y + offset).rem_euclid(2 * height);
                        let row = row.min(2 * height - 1 - row) as usize;
                        source.data()[row * stride + i]
                    })
                    .sum();
            }
        }
    }

    #[test]
    fn strips_give_the_same_pixels_as_the_whole_image() {
        let (width, halo) = (5, 4);
        // Heights that leave a last strip thinner than the halo, and strips of only halo rows.
        for height in [37, 41, 64] {
            for strip_rows in [halo, 9, 16] {
                let mut whole = image(width, height, 2);
                let mut strips = whole.clone();
                sum_rows(&mut whole, halo);
                let plan = StripPlan {
                    rows: strip_rows,
                    halo,
                    scratch_bytes: 0,
                };
                let mut calls = 0;
                plan.run(&mut strips, |window, first_row| {
                    assert!(window.height() <= strip_rows + 2 * halo);
                    assert_eq!(first_row, (calls * strip_rows).saturating_sub(halo));
                    calls += 1;
                    sum_rows(window, halo);
                    Ok(())
                })
                .expect("strips");
                assert_eq!(calls, height.div_ceil(strip_rows));
                assert_eq!(strips, whole, "{height} rows in strips of {strip_rows}");
            }
        }
    }

    #[test]
    fn the_scratch_of_strips_does_not_grow_with_the_photo() {
        let scratch = |rows: usize| (100 * PIXEL_SCRATCH).checked_mul(rows);
        let limit = |rows: usize| 100 * PIXEL_SCRATCH * rows;
        let plan = |height, strip_limit| {
            StripPlan::with_limits(100, height, 10, scratch, limit(200), strip_limit).expect("plan")
        };
        // What fits runs at once.
        let whole = plan(200, limit(100));
        assert_eq!((whole.rows, whole.scratch_bytes), (200, limit(200)));
        // One row more does not; the strip limit then covers the window and kept rows too.
        let strips = plan(201, limit(100));
        assert!(strips.rows < 100);
        assert!(strips.scratch_bytes <= limit(100));
        assert_eq!(plan(20_000, limit(100)), strips);
        // A limit too small for the halo still makes progress.
        assert_eq!(plan(201, 1).rows, 10);
        assert!(StripPlan::new(usize::MAX, 2, 10, usize::MAX, |_| None).is_err());
    }
}
