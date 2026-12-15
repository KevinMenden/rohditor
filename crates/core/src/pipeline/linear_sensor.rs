//! Normalization for linear sensor data: frames that are already demosaiced,
//! such as linear DNGs from phones and DNG converters. They hold three
//! components per pixel and no color filter array, so they skip highlight
//! reconstruction and demosaicing and enter the pipeline as camera-native RGB.

use rayon::prelude::*;
use rohditor_image::{ImageRegion, LinearRgbImage, LinearRgbSpace, allocate_zeroed_f32};
use rohditor_raw::{LevelPattern, PhotometricInterpretation, RawFileInfo, RawFrame};

use super::RawCropPolicy;
use super::sensor::{crop_region, invalid_dimensions};
use crate::{CancellationToken, PipelineError};

/// Components of every linear pixel: red, green and blue camera channels.
const COMPONENTS: usize = 3;

/// Pixel-storage-independent normalization metadata for linear RGB data.
#[derive(Debug, Clone, PartialEq)]
pub struct LinearNormalization {
    sensor_dimensions: (usize, usize),
    row_stride: usize,
    crop: ImageRegion,
    black: [f32; COMPONENTS],
    white: [f32; COMPONENTS],
}

impl LinearNormalization {
    /// Whether `info` describes linear RGB data rather than a mosaic.
    #[must_use]
    pub fn describes(info: &RawFileInfo) -> bool {
        info.photometric_interpretation == PhotometricInterpretation::LinearRaw
    }

    /// Resolve and validate the normalization metadata for one decoded frame.
    pub fn from_frame(frame: &RawFrame, crop_policy: RawCropPolicy) -> Result<Self, PipelineError> {
        let info = &frame.info;
        if !Self::describes(info) || info.components_per_pixel != COMPONENTS {
            return Err(PipelineError::InvalidMetadata {
                field: "components_per_pixel",
                reason: format!(
                    "linear normalization requires {COMPONENTS}-component linear RGB, received \
                     {} components of {:?}",
                    info.components_per_pixel, info.photometric_interpretation
                ),
            });
        }
        validate_samples(frame)?;
        let black = component_blacks(&info.black_levels)?;
        let white = component_whites(&info.white_levels)?;
        if let Some(component) = (0..COMPONENTS).find(|&c| white[c] <= black[c]) {
            return Err(PipelineError::InvalidMetadata {
                field: "white_levels",
                reason: format!(
                    "white level {} must exceed black level {} (component {component})",
                    white[component], black[component]
                ),
            });
        }
        Ok(Self {
            sensor_dimensions: (info.width, info.height),
            row_stride: frame.row_stride,
            crop: crop_region(info, crop_policy)?,
            black,
            white,
        })
    }

    /// The developed crop, in pixels of the decoded frame.
    #[must_use]
    pub const fn crop(&self) -> ImageRegion {
        self.crop
    }

    /// Width and height of the developed crop.
    #[must_use]
    pub const fn crop_dimensions(&self) -> (usize, usize) {
        (self.crop.width, self.crop.height)
    }

    /// Black and white level of each component (red, green, blue).
    #[must_use]
    pub const fn levels(&self) -> ([f32; COMPONENTS], [f32; COMPONENTS]) {
        (self.black, self.white)
    }

    /// Bytes of the normalized camera RGB image.
    pub fn normalized_bytes(&self) -> Result<usize, PipelineError> {
        self.crop
            .width
            .checked_mul(self.crop.height)
            .and_then(|pixels| pixels.checked_mul(COMPONENTS * size_of::<f32>()))
            .ok_or_else(|| {
                invalid_dimensions(
                    self.crop.width,
                    self.crop.height,
                    self.crop.width,
                    "normalized RGB byte count overflowed",
                )
            })
    }

    /// The crop as camera-native RGB, black at 0 and white at 1, clipped to
    /// that range.
    pub(crate) fn normalize_full(
        &self,
        frame: &RawFrame,
        cancellation: &CancellationToken,
    ) -> Result<LinearRgbImage<f32>, PipelineError> {
        cancellation.checkpoint()?;
        if (frame.info.width, frame.info.height) != self.sensor_dimensions
            || frame.row_stride != self.row_stride
        {
            return Err(PipelineError::InvalidMetadata {
                field: "raw_frame",
                reason: "decoded frame does not match its linear normalization".to_owned(),
            });
        }
        let (width, height) = self.crop_dimensions();
        let output_stride = width * COMPONENTS;
        let mut normalized = allocate_zeroed_f32(self.normalized_bytes()? / size_of::<f32>())?;
        let scale = [0, 1, 2].map(|c| 1.0 / (self.white[c] - self.black[c]));
        normalized
            .par_chunks_mut(output_stride)
            .enumerate()
            .try_for_each(|(y, output_row)| -> Result<(), PipelineError> {
                cancellation.checkpoint()?;
                let start = (self.crop.y + y) * self.row_stride + self.crop.x * COMPONENTS;
                let source_row = &frame.mosaic[start..start + output_stride];
                for (index, (destination, &sample)) in
                    output_row.iter_mut().zip(source_row).enumerate()
                {
                    let c = index % COMPONENTS;
                    // As in the DNG SDK, values past black and white are clipped:
                    // linear data has no highlight handling to use them.
                    *destination = ((f32::from(sample) - self.black[c]) * scale[c]).clamp(0.0, 1.0);
                }
                Ok(())
            })?;
        cancellation.checkpoint()?;
        LinearRgbImage::new(
            width,
            height,
            output_stride,
            LinearRgbSpace::CameraNative,
            normalized,
        )
        .map_err(Into::into)
    }
}

fn validate_samples(frame: &RawFrame) -> Result<(), PipelineError> {
    let info = &frame.info;
    let minimum_stride = info.width.checked_mul(COMPONENTS);
    let expected = frame.row_stride.checked_mul(info.height);
    if minimum_stride.is_none_or(|minimum| frame.row_stride < minimum)
        || expected != Some(frame.mosaic.len())
    {
        return Err(invalid_dimensions(
            info.width,
            info.height,
            frame.row_stride,
            &format!(
                "decoded buffer has {} samples, expected {COMPONENTS} per pixel",
                frame.mosaic.len()
            ),
        ));
    }
    Ok(())
}

/// One black level per component: the mean over the repeat pattern, which is
/// a single value or one per component for the linear DNGs seen so far.
fn component_blacks(levels: &LevelPattern) -> Result<[f32; COMPONENTS], PipelineError> {
    let invalid = || PipelineError::InvalidMetadata {
        field: "black_levels",
        reason: format!(
            "expected one value or one per component, found {} values for {} components",
            levels.values.len(),
            levels.components_per_pixel
        ),
    };
    let per_component = levels.components_per_pixel;
    if levels.values.is_empty()
        || !matches!(per_component, 1 | COMPONENTS)
        || !levels.values.len().is_multiple_of(per_component)
        || levels.values.iter().any(|value| !value.is_finite())
    {
        return Err(invalid());
    }
    let sites = (levels.values.len() / per_component) as f32;
    Ok([0, 1, 2].map(|c| {
        let component = if per_component == 1 { 0 } else { c };
        levels
            .values
            .iter()
            .skip(component)
            .step_by(per_component)
            .sum::<f32>()
            / sites
    }))
}

fn component_whites(levels: &[f32]) -> Result<[f32; COMPONENTS], PipelineError> {
    let white = match levels {
        [global] => [*global; COMPONENTS],
        [red, green, blue] => [*red, *green, *blue],
        _ => {
            return Err(PipelineError::InvalidMetadata {
                field: "white_levels",
                reason: format!("expected 1 or {COMPONENTS} values, found {}", levels.len()),
            });
        }
    };
    if white.iter().any(|value| !value.is_finite()) {
        return Err(PipelineError::InvalidMetadata {
            field: "white_levels",
            reason: "all white levels must be finite".to_owned(),
        });
    }
    Ok(white)
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use rohditor_raw::ImageRect;

    use super::*;
    use crate::pipeline::sensor::tests::info as mosaic_info;

    /// A 4x3 linear frame whose samples encode their position and component.
    fn frame() -> RawFrame {
        let mut info = mosaic_info("RGGB");
        info.width = 4;
        info.height = 3;
        info.components_per_pixel = 3;
        info.photometric_interpretation = PhotometricInterpretation::LinearRaw;
        info.active_area = None;
        info.crop_area = Some(ImageRect {
            x: 1,
            y: 1,
            width: 3,
            height: 2,
        });
        info.black_levels = LevelPattern {
            values: vec![100.0, 200.0, 300.0],
            repeat_width: 1,
            repeat_height: 1,
            components_per_pixel: 3,
        };
        info.white_levels = vec![1100.0];
        let mosaic = (0..4 * 3 * 3)
            .map(|index| 300 + u16::try_from(index).expect("small"))
            .collect::<Vec<_>>();
        RawFrame {
            info,
            row_stride: 12,
            mosaic: Arc::from(mosaic),
        }
    }

    #[test]
    fn normalizes_each_component_inside_the_crop() {
        let frame = frame();
        let contract = LinearNormalization::from_frame(&frame, RawCropPolicy::Recommended)
            .expect("valid linear frame");
        let image = contract
            .normalize_full(&frame, &CancellationToken::new())
            .expect("normalized");

        assert_eq!((image.width(), image.height()), (3, 2));
        assert_eq!(image.space(), LinearRgbSpace::CameraNative);
        // Row 1, column 1 starts at sample 12 + 3 = 15: 315, 316, 317.
        let expected = [
            (315.0 - 100.0) / 1000.0,
            (316.0 - 200.0) / 900.0,
            (317.0 - 300.0) / 800.0,
        ];
        for (actual, expected) in image.data()[..3].iter().zip(expected) {
            assert!((actual - expected).abs() < 1.0e-6, "{actual} != {expected}");
        }
        // The last pixel of the crop: row 2, column 3, sample 24 + 9 + 2 = 35.
        let last = image.data()[image.data().len() - 1];
        assert!((last - (335.0 - 300.0) / 800.0).abs() < 1.0e-6);
        assert_eq!(
            contract.normalized_bytes().expect("bytes"),
            3 * 2 * 3 * size_of::<f32>()
        );
    }

    #[test]
    fn values_past_black_and_white_are_clipped() {
        let mut frame = frame();
        let mut samples = frame.mosaic.to_vec();
        // The first pixel of the crop: far above red's white, below green's black.
        (samples[15], samples[16]) = (u16::MAX, 0);
        frame.mosaic = Arc::from(samples);
        let image = LinearNormalization::from_frame(&frame, RawCropPolicy::Recommended)
            .expect("valid linear frame")
            .normalize_full(&frame, &CancellationToken::new())
            .expect("normalized");

        assert_eq!(image.data()[..2], [1.0, 0.0]);
    }

    #[test]
    fn mosaics_and_bad_levels_are_refused() {
        let mut mosaic = frame();
        mosaic.info.photometric_interpretation = mosaic_info("RGGB").photometric_interpretation;
        assert!(LinearNormalization::from_frame(&mosaic, RawCropPolicy::Recommended).is_err());

        let mut inverted = frame();
        inverted.info.white_levels = vec![250.0];
        assert!(LinearNormalization::from_frame(&inverted, RawCropPolicy::Recommended).is_err());

        let mut short = frame();
        short.mosaic = Arc::from(vec![0_u16; 10]);
        assert!(LinearNormalization::from_frame(&short, RawCropPolicy::Recommended).is_err());
    }
}
