//! The pixels of a finished local detail copy: as developed, or at half the size when a large
//! photo with several copies would not fit the working set otherwise.

use std::mem::size_of;

#[cfg(feature = "raw")]
use half::{f16, slice::HalfFloatSliceExt};
use rohditor_image::LinearRgbImage;

#[derive(Debug)]
pub(crate) enum DetailPixels {
    Full(LinearRgbImage<f32>),
    /// Rounded to 16-bit floats, whose 11 significant bits are far finer than the noise of a RAW.
    #[cfg(feature = "raw")]
    Half {
        width: usize,
        height: usize,
        values: Vec<f16>,
    },
}

impl DetailPixels {
    pub(crate) fn dimensions(&self) -> (usize, usize) {
        match self {
            Self::Full(image) => (image.width(), image.height()),
            #[cfg(feature = "raw")]
            Self::Half { width, height, .. } => (*width, *height),
        }
    }

    pub(crate) fn bytes(&self) -> usize {
        match self {
            Self::Full(image) => size_of_val(image.data()),
            #[cfg(feature = "raw")]
            Self::Half { values, .. } => size_of_val(values.as_slice()),
        }
    }

    /// Bytes of the `scratch` that [`Self::row`] fills.
    pub(crate) fn row_scratch_bytes(&self) -> usize {
        match self {
            Self::Full(_) => 0,
            #[cfg(feature = "raw")]
            Self::Half { width, .. } => width.saturating_mul(3 * size_of::<f32>()),
        }
    }

    /// The interleaved pixels of row `y`, read through `scratch` if they are not stored as `f32`.
    #[cfg_attr(not(feature = "raw"), allow(unused_variables, clippy::ptr_arg))]
    pub(crate) fn row<'a>(&'a self, y: usize, scratch: &'a mut Vec<f32>) -> &'a [f32] {
        match self {
            Self::Full(image) => {
                let start = y * image.row_stride();
                &image.data()[start..start + image.width() * 3]
            }
            #[cfg(feature = "raw")]
            Self::Half { width, values, .. } => {
                let samples = width * 3;
                scratch.resize(samples, 0.0);
                values[y * samples..(y + 1) * samples].convert_to_f32_slice(scratch);
                scratch
            }
        }
    }

    /// These pixels at half the size.
    #[cfg(feature = "raw")]
    pub(crate) fn into_half(self) -> Result<Self, crate::PipelineError> {
        use rayon::prelude::*;

        let Self::Full(image) = self else {
            return Ok(self);
        };
        let (width, height) = (image.width(), image.height());
        let (samples, elements) = (width * 3, width * 3 * height);
        let mut values = Vec::new();
        values
            .try_reserve_exact(elements)
            .map_err(|_| crate::PipelineError::Allocation { elements })?;
        values.resize(elements, f16::ZERO);
        values
            .par_chunks_mut(samples)
            .zip(image.data().par_chunks(image.row_stride()))
            .for_each(|(half, full)| half.convert_from_f32_slice(&full[..samples]));
        Ok(Self::Half {
            width,
            height,
            values,
        })
    }
}

#[cfg(all(test, feature = "raw"))]
mod tests {
    use rohditor_image::LinearRgbSpace;

    use super::*;

    #[test]
    fn half_size_pixels_keep_their_place_and_eleven_bits() {
        // Padded rows, and another value in every sample.
        let (width, height, stride) = (5, 3, 17);
        let data = (0..stride * height)
            .map(|index| 0.000_2 * 1.27_f32.powi(index as i32) - 0.1)
            .collect();
        let image = LinearRgbImage::new(width, height, stride, LinearRgbSpace::Rec2020D65, data)
            .expect("valid test image");
        let full = DetailPixels::Full(image.clone());
        let half = DetailPixels::Full(image).into_half().expect("fits");
        assert_eq!(half.dimensions(), (width, height));
        assert_eq!(half.bytes(), width * height * 3 * size_of::<f16>());

        let (mut unused, mut scratch) = (Vec::new(), Vec::new());
        for y in 0..height {
            let expected = full.row(y, &mut unused);
            let row = half.row(y, &mut scratch);
            assert_eq!(row.len(), width * 3);
            for (value, expected) in row.iter().zip(expected) {
                // Values below 2^-14 have fewer bits, but no larger errors.
                let rounding = expected.abs().max(2.0_f32.powi(-14)) / 2048.0;
                assert!(
                    (value - expected).abs() <= rounding,
                    "{value} vs {expected}"
                );
            }
        }
        assert!(unused.is_empty());
        assert_eq!(size_of_val(scratch.as_slice()), half.row_scratch_bytes());
    }
}
