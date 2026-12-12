//! Post-render AI upscaling of sRGB **Display RGB** export images before
//! output color-space conversion, optional output sharpening, and quantization.

use rayon::prelude::*;
use rohditor_color::{LINEAR_SRGB_TO_LINEAR_DISPLAY_P3, linear_srgb_to_srgb, srgb_to_linear_srgb};
use rohditor_detail::{DetailError, sharpen_output};
use rohditor_image::{DisplayColorSpace, DisplayRgbImage, allocate_zeroed_f32};
use rohditor_neural::Upscaler;

use crate::cpu::{quantize_u8, quantize_u16};
use crate::{
    DitherMode, ExportColorSpace, ExportImage, OutputBitDepth, OutputSharpening, PipelineError,
};

/// Scale an sRGB **Display RGB** `image` through `upscaler`, convert to `color_space`,
/// apply optional [`OutputSharpening`], and quantize to `bit_depth` with `dithering`.
pub fn upscale_export_image(
    image: ExportImage,
    upscaler: &Upscaler,
    color_space: ExportColorSpace,
    sharpening: Option<OutputSharpening>,
    bit_depth: OutputBitDepth,
    dithering: DitherMode,
    cancelled: &(dyn Fn() -> bool + Sync),
) -> Result<ExportImage, PipelineError> {
    if cancelled() {
        return Err(PipelineError::Cancelled);
    }
    if image.color_space() != DisplayColorSpace::SRGB {
        return Err(PipelineError::WrongImageState {
            expected: DisplayColorSpace::SRGB.description(),
            actual: image.color_space().description(),
        });
    }

    let srgb_f32 = to_srgb_f32(image)?;
    let mut upscaled = upscaler.upscale(&srgb_f32, cancelled)?;
    drop(srgb_f32);

    if color_space == ExportColorSpace::DisplayP3 {
        upscaled = convert_srgb_to_display_p3(upscaled, cancelled)?;
    }

    if let Some(sharpening) = sharpening {
        sharpen_output(&mut upscaled, sharpening.params(), &|| cancelled()).map_err(|error| {
            match error {
                DetailError::Cancelled => PipelineError::Cancelled,
                other => PipelineError::InvalidRecipe {
                    field: "output sharpening",
                    reason: other.to_string(),
                },
            }
        })?;
    }

    if cancelled() {
        return Err(PipelineError::Cancelled);
    }

    match bit_depth {
        OutputBitDepth::Eight => Ok(ExportImage::Rgb8(quantize_u8(&upscaled, dithering)?)),
        OutputBitDepth::Sixteen => Ok(ExportImage::Rgb16(quantize_u16(&upscaled, dithering)?)),
    }
}

fn to_srgb_f32(image: ExportImage) -> Result<DisplayRgbImage<f32>, PipelineError> {
    let width = image.width();
    let height = image.height();
    let src_stride = image.row_stride();
    let dst_stride = width
        .checked_mul(3)
        .ok_or_else(|| overflow(width, height))?;
    let elements = dst_stride
        .checked_mul(height)
        .ok_or_else(|| overflow(width, height))?;
    let mut data = allocate_zeroed_f32(elements)?;

    match image {
        ExportImage::Rgb8(src) => {
            let src_data = src.data();
            data.par_chunks_mut(dst_stride)
                .enumerate()
                .for_each(|(y, dst_row)| {
                    let src_row = &src_data[y * src_stride..y * src_stride + dst_stride];
                    for (dst, &sample) in dst_row.iter_mut().zip(src_row) {
                        *dst = f32::from(sample) / 255.0;
                    }
                });
        }
        ExportImage::Rgb16(src) => {
            let src_data = src.data();
            data.par_chunks_mut(dst_stride)
                .enumerate()
                .for_each(|(y, dst_row)| {
                    let src_row = &src_data[y * src_stride..y * src_stride + dst_stride];
                    for (dst, &sample) in dst_row.iter_mut().zip(src_row) {
                        *dst = f32::from(sample) / 65_535.0;
                    }
                });
        }
    }

    Ok(DisplayRgbImage::new(
        width,
        height,
        dst_stride,
        DisplayColorSpace::SRGB,
        data,
    )?)
}

fn convert_srgb_to_display_p3(
    image: DisplayRgbImage<f32>,
    cancelled: &(dyn Fn() -> bool + Sync),
) -> Result<DisplayRgbImage<f32>, PipelineError> {
    let (width, height, stride) = (image.width(), image.height(), image.row_stride());
    let visible = width * 3;
    let mut data = image.into_data();
    data.par_chunks_mut(stride)
        .try_for_each(|row| -> Result<(), PipelineError> {
            if cancelled() {
                return Err(PipelineError::Cancelled);
            }
            for pixel in row[..visible].as_chunks_mut::<3>().0 {
                let linear_srgb = [
                    srgb_to_linear_srgb(pixel[0]),
                    srgb_to_linear_srgb(pixel[1]),
                    srgb_to_linear_srgb(pixel[2]),
                ];
                let linear_p3 = LINEAR_SRGB_TO_LINEAR_DISPLAY_P3.transform(linear_srgb);
                *pixel = linear_p3.map(|v| linear_srgb_to_srgb(v.clamp(0.0, 1.0)));
            }
            Ok(())
        })?;
    Ok(DisplayRgbImage::new(
        width,
        height,
        stride,
        DisplayColorSpace::DISPLAY_P3,
        data,
    )?)
}

fn overflow(width: usize, height: usize) -> PipelineError {
    PipelineError::InvalidDimensions {
        width,
        height,
        row_stride: 0,
        reason: "upscaled export buffer size overflowed".to_owned(),
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use std::sync::atomic::{AtomicBool, Ordering};

    use rohditor_color::LINEAR_DISPLAY_P3_TO_LINEAR_SRGB;
    use rohditor_neural::{
        ModelId, NeuralError, PACKAGE_CONTRACT_VERSION, TileRunner, TileTensor, UpscaleFactor,
    };

    use super::*;
    use crate::{OutputMedium, OutputSharpeningStrength};

    struct NearestRunner(usize);

    impl TileRunner for NearestRunner {
        fn run_tile(&self, input: &TileTensor) -> Result<TileTensor, NeuralError> {
            let (in_h, in_w) = (input.height(), input.width());
            let (out_h, out_w) = (in_h * self.0, in_w * self.0);
            let mut data = vec![0.0_f32; 3 * out_h * out_w];
            let plane = out_h * out_w;
            for c in 0..3 {
                let src = input.plane(c);
                let dst = &mut data[c * plane..(c + 1) * plane];
                for sy in 0..in_h {
                    for sx in 0..in_w {
                        let v = src[sy * in_w + sx];
                        for dy in 0..self.0 {
                            for dx in 0..self.0 {
                                dst[(sy * self.0 + dy) * out_w + sx * self.0 + dx] = v;
                            }
                        }
                    }
                }
            }
            TileTensor::new(3, out_h, out_w, data)
        }
    }

    fn upscaler(factor: UpscaleFactor) -> Upscaler {
        Upscaler::new(
            Box::new(NearestRunner(factor.scale())),
            ModelId {
                contract_version: PACKAGE_CONTRACT_VERSION,
                sha256: [1; 32],
            },
            factor,
            48,
        )
        .unwrap()
    }

    #[test]
    fn upscales_8bit_and_16bit_with_sharpening_and_dithering() {
        let image8 = ExportImage::Rgb8(
            DisplayRgbImage::new(
                7,
                5,
                21,
                DisplayColorSpace::SRGB,
                (0..7 * 5 * 3).map(|i| ((i * 29) % 256) as u8).collect(),
            )
            .unwrap(),
        );
        let out8 = upscale_export_image(
            image8,
            &upscaler(UpscaleFactor::X2),
            ExportColorSpace::Srgb,
            Some(OutputSharpening {
                medium: OutputMedium::Screen,
                strength: OutputSharpeningStrength::Standard,
            }),
            OutputBitDepth::Eight,
            DitherMode::Ordered8x8,
            &|| false,
        )
        .unwrap();
        assert!(matches!(out8, ExportImage::Rgb8(_)));
        assert_eq!((out8.width(), out8.height()), (14, 10));
        assert_eq!(out8.color_space(), DisplayColorSpace::SRGB);

        let image16 = ExportImage::Rgb16(
            DisplayRgbImage::new(
                7,
                5,
                21,
                DisplayColorSpace::SRGB,
                (0..7 * 5 * 3)
                    .map(|i| ((i * 1973) % 65_536) as u16)
                    .collect(),
            )
            .unwrap(),
        );
        let out16 = upscale_export_image(
            image16,
            &upscaler(UpscaleFactor::X4),
            ExportColorSpace::Srgb,
            None,
            OutputBitDepth::Sixteen,
            DitherMode::None,
            &|| false,
        )
        .unwrap();
        assert!(matches!(out16, ExportImage::Rgb16(_)));
        assert_eq!((out16.width(), out16.height()), (28, 20));
    }

    #[test]
    fn display_p3_conversion_round_trips_srgb_primaries() {
        // Pure sRGB red -> Display P3 should reduce red / lift green within P3 primaries and round-trip back.
        let srgb =
            DisplayRgbImage::new(3, 2, 9, DisplayColorSpace::SRGB, [255, 0, 0].repeat(6)).unwrap();
        let out = upscale_export_image(
            ExportImage::Rgb8(srgb),
            &upscaler(UpscaleFactor::X2),
            ExportColorSpace::DisplayP3,
            None,
            OutputBitDepth::Sixteen,
            DitherMode::None,
            &|| false,
        )
        .unwrap();
        assert_eq!(out.color_space(), DisplayColorSpace::DISPLAY_P3);
        assert_eq!((out.width(), out.height()), (6, 4));
        let ExportImage::Rgb16(p3) = out else {
            panic!("expected 16-bit Display P3 output");
        };
        let px = p3.pixel(0, 0).unwrap();
        let linear_p3 = [
            srgb_to_linear_srgb(f32::from(px[0]) / 65_535.0),
            srgb_to_linear_srgb(f32::from(px[1]) / 65_535.0),
            srgb_to_linear_srgb(f32::from(px[2]) / 65_535.0),
        ];
        let back_srgb = LINEAR_SRGB_TO_LINEAR_DISPLAY_P3.transform([1.0, 0.0, 0.0]);
        let round_tripped = LINEAR_DISPLAY_P3_TO_LINEAR_SRGB.transform(linear_p3);
        assert!((linear_p3[0] - back_srgb[0]).abs() < 1e-4);
        assert!((round_tripped[0] - 1.0).abs() < 1e-4);
        assert!(round_tripped[1].abs() < 1e-4);
        assert!(round_tripped[2].abs() < 1e-4);
    }

    #[test]
    fn rejects_non_srgb_and_honors_cancellation() {
        let p3 =
            DisplayRgbImage::new(2, 2, 6, DisplayColorSpace::DISPLAY_P3, vec![128; 12]).unwrap();
        let err = upscale_export_image(
            ExportImage::Rgb8(p3),
            &upscaler(UpscaleFactor::X2),
            ExportColorSpace::Srgb,
            None,
            OutputBitDepth::Eight,
            DitherMode::None,
            &|| false,
        )
        .unwrap_err();
        assert!(matches!(err, PipelineError::WrongImageState { .. }));

        let cancel = AtomicBool::new(true);
        let srgb = DisplayRgbImage::new(2, 2, 6, DisplayColorSpace::SRGB, vec![128; 12]).unwrap();
        let err = upscale_export_image(
            ExportImage::Rgb8(srgb),
            &upscaler(UpscaleFactor::X2),
            ExportColorSpace::Srgb,
            None,
            OutputBitDepth::Eight,
            DitherMode::None,
            &|| cancel.load(Ordering::Relaxed),
        )
        .unwrap_err();
        assert!(matches!(err, PipelineError::Cancelled));
    }
}
