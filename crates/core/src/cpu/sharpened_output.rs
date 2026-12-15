//! Export output with output sharpening between encoding and quantization.
//!
//! The fused conversion in `cpu::display` encodes and quantizes in one
//! pass. Output sharpening needs the transfer-encoded floats in between, so
//! this path runs `render_display::<f32>`, sharpens, then quantizes with
//! the same `OutputSample` rounding and dither.

use rayon::prelude::*;
use rohditor_detail::{DetailError, OutputSharpen, sharpen_output};
use rohditor_image::{DisplayColorSpace, DisplayRgbImage, LinearRgbImage};

use super::display::{DisplayOutput, OutputSample, quantization_dither, render_display};
use crate::{
    CancellationToken, DitherMode, ExportImage, GamutMappingDiagnostics, OutputBitDepth,
    OutputGeometry, OutputPolicy, PipelineError,
};

/// Encode `image` to `color_space` floats, sharpen, and quantize to `bit_depth`.
#[allow(clippy::too_many_arguments)]
pub(crate) fn render_sharpened_export(
    image: &LinearRgbImage<f32>,
    geometry: OutputGeometry,
    color_space: DisplayColorSpace,
    output_policy: OutputPolicy,
    dithering: DitherMode,
    bit_depth: OutputBitDepth,
    sharpening: OutputSharpen,
    cancellation: &CancellationToken,
) -> Result<(ExportImage, GamutMappingDiagnostics), PipelineError> {
    let (mut encoded, diagnostics) = render_display::<f32>(
        image,
        &DisplayOutput {
            geometry,
            color_space,
            output_policy,
            dithering: DitherMode::None,
        },
        cancellation,
    )?;
    sharpen_output(&mut encoded, sharpening, &|| cancellation.is_cancelled()).map_err(|error| {
        match error {
            DetailError::Cancelled => PipelineError::Cancelled,
            other => PipelineError::InvalidRecipe {
                field: "output sharpening",
                reason: other.to_string(),
            },
        }
    })?;
    let image = match bit_depth {
        OutputBitDepth::Eight => ExportImage::Rgb8(quantize_u8(&encoded, dithering)?),
        OutputBitDepth::Sixteen => ExportImage::Rgb16(quantize_u16(&encoded, dithering)?),
    };
    Ok((image, diagnostics))
}

/// Bytes of the transfer-encoded float buffer plus the sharpening planes.
/// `None` on overflow.
pub(crate) fn sharpened_output_bytes(width: usize, height: usize) -> Option<usize> {
    let encoded = width
        .checked_mul(height)?
        .checked_mul(3 * size_of::<f32>())?;
    encoded.checked_add(rohditor_detail::output_sharpen_scratch_bytes(
        width, height,
    )?)
}

pub(crate) fn quantize_u8(
    image: &DisplayRgbImage<f32>,
    dithering: DitherMode,
) -> Result<DisplayRgbImage<u8>, PipelineError> {
    quantize(image, dithering)
}

pub(crate) fn quantize_u16(
    image: &DisplayRgbImage<f32>,
    dithering: DitherMode,
) -> Result<DisplayRgbImage<u16>, PipelineError> {
    quantize(image, dithering)
}

fn quantize<T: OutputSample>(
    image: &DisplayRgbImage<f32>,
    dithering: DitherMode,
) -> Result<DisplayRgbImage<T>, PipelineError> {
    let (width, height, stride) = (image.width(), image.height(), image.row_stride());
    let mut output = T::allocate_zeroed(image.data().len())?;
    output
        .par_chunks_mut(stride)
        .zip(image.data().par_chunks(stride))
        .enumerate()
        .for_each(|(y, (out_row, in_row))| {
            let pixels = out_row
                .as_chunks_mut::<3>()
                .0
                .iter_mut()
                .zip(in_row.as_chunks::<3>().0);
            for (x, (out, value)) in pixels.enumerate() {
                let dither = if T::USES_DITHER {
                    quantization_dither(dithering, x, y)
                } else {
                    0.0
                };
                for (out, value) in out.iter_mut().zip(value) {
                    *out = T::from_encoded(*value, dither);
                }
            }
        });
    Ok(DisplayRgbImage::new(
        width,
        height,
        stride,
        image.color_space(),
        output,
    )?)
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use rohditor_image::{LinearRgbSpace, Orientation};

    use super::*;

    /// Asymmetric 5x3 linear image with values above 1, a negative sample
    /// and a saturated color, so gamut mapping and clamping are exercised.
    fn test_image() -> LinearRgbImage<f32> {
        let data = (0..5 * 3 * 3)
            .map(|i| match i {
                4 => -0.05,
                7 => 1.6,
                _ => (i as f32 * 0.37).sin().abs(),
            })
            .collect();
        LinearRgbImage::new(5, 3, 15, LinearRgbSpace::Rec2020D65, data).unwrap()
    }

    /// With no amount the sharpened path must match the fused conversion
    /// bit for bit in every output color space, so only the sharpening itself
    /// changes pixels.
    #[test]
    fn zero_amount_matches_the_fused_conversion() {
        let image = test_image();
        let geometry = OutputGeometry::new(5, 3, Orientation::Rotate90, None).unwrap();
        let none = OutputSharpen {
            sigma: 1.0,
            amount: 0.0,
            threshold: 0.0,
            overshoot: 0.0,
        };
        let policy = OutputPolicy::ChromaCompressToSrgb;
        let token = CancellationToken::new();

        for color_space in [DisplayColorSpace::SRGB, DisplayColorSpace::DISPLAY_P3] {
            let (sharpened, diagnostics) = render_sharpened_export(
                &image,
                geometry,
                color_space,
                policy,
                DitherMode::Ordered8x8,
                OutputBitDepth::Eight,
                none,
                &token,
            )
            .unwrap();
            let (fused, fused_diagnostics) = render_display::<u8>(
                &image,
                &DisplayOutput {
                    geometry,
                    color_space,
                    output_policy: policy,
                    dithering: DitherMode::Ordered8x8,
                },
                &token,
            )
            .unwrap();
            let ExportImage::Rgb8(sharpened) = sharpened else {
                panic!("expected 8-bit output");
            };
            assert_eq!(sharpened, fused);
            assert_eq!(diagnostics, fused_diagnostics);

            let (sharpened, _) = render_sharpened_export(
                &image,
                geometry,
                color_space,
                policy,
                DitherMode::None,
                OutputBitDepth::Sixteen,
                none,
                &token,
            )
            .unwrap();
            let (fused, _) = render_display::<u16>(
                &image,
                &DisplayOutput {
                    geometry,
                    color_space,
                    output_policy: policy,
                    dithering: DitherMode::None,
                },
                &token,
            )
            .unwrap();
            let ExportImage::Rgb16(sharpened) = sharpened else {
                panic!("expected 16-bit output");
            };
            assert_eq!(sharpened, fused);
        }
    }

    #[test]
    fn cancellation_is_reported() {
        let token = CancellationToken::new();
        token.cancel();
        let geometry = OutputGeometry::new(5, 3, Orientation::Normal, None).unwrap();
        let result = render_sharpened_export(
            &test_image(),
            geometry,
            DisplayColorSpace::SRGB,
            OutputPolicy::ClipToSrgb,
            DitherMode::None,
            OutputBitDepth::Eight,
            OutputSharpen {
                sigma: 1.0,
                amount: 0.5,
                threshold: 0.0,
                overshoot: 0.02,
            },
            &token,
        );
        assert!(matches!(result, Err(PipelineError::Cancelled)));
    }
}
