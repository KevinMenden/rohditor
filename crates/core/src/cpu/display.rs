//! Orientation-aware display conversion and deterministic quantization.

use rayon::prelude::*;
use rohditor_image::{
    DisplayColorSpace, DisplayRgbImage, ImageError, LinearRgbImage, LinearRgbSpace, Orientation,
    allocate_zeroed_f32, allocate_zeroed_u8, allocate_zeroed_u16,
};

use serde::{Deserialize, Serialize};

use super::common::{invalid_dimensions, require_space};
use crate::color::DisplayOutputTransform;
use crate::{
    CancellationToken, GamutMappingDiagnostics, OutputGeometry, OutputPolicy, PipelineError,
};

/// Quantization dithering applied after the output transfer function.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DitherMode {
    #[default]
    None,
    Ordered8x8,
}

mod sealed {
    pub trait Sealed {}
    impl Sealed for u8 {}
    impl Sealed for u16 {}
    impl Sealed for f32 {}
}

/// Output sample type supported by [`render_display`]: quantized `u8` / `u16`,
/// or transfer-encoded `f32`.
pub trait OutputSample: Copy + Send + Sync + sealed::Sealed + 'static {
    /// Bit depth recorded in tracing spans (`8`, `16` or `32`).
    const BIT_DEPTH: u8;
    /// Whether quantization adds a dither offset (`false` for `f32`).
    const USES_DITHER: bool;

    #[doc(hidden)]
    fn allocate_zeroed(elements: usize) -> Result<Vec<Self>, ImageError>;

    /// Quantize one transfer-encoded sample in `[0, 1]` with `dither`
    /// (identity for `f32`).
    fn from_encoded(encoded: f32, dither: f32) -> Self;
}

impl OutputSample for u8 {
    const BIT_DEPTH: u8 = 8;
    const USES_DITHER: bool = true;

    fn allocate_zeroed(elements: usize) -> Result<Vec<Self>, ImageError> {
        allocate_zeroed_u8(elements)
    }

    #[inline(always)]
    fn from_encoded(encoded: f32, dither: f32) -> Self {
        (encoded * 255.0 + dither).round().clamp(0.0, 255.0) as Self
    }
}

impl OutputSample for u16 {
    const BIT_DEPTH: u8 = 16;
    const USES_DITHER: bool = true;

    fn allocate_zeroed(elements: usize) -> Result<Vec<Self>, ImageError> {
        allocate_zeroed_u16(elements)
    }

    #[inline(always)]
    fn from_encoded(encoded: f32, dither: f32) -> Self {
        (encoded * 65_535.0 + dither).round().clamp(0.0, 65_535.0) as Self
    }
}

impl OutputSample for f32 {
    const BIT_DEPTH: u8 = 32;
    const USES_DITHER: bool = false;

    fn allocate_zeroed(elements: usize) -> Result<Vec<Self>, ImageError> {
        allocate_zeroed_f32(elements)
    }

    #[inline(always)]
    fn from_encoded(encoded: f32, _dither: f32) -> Self {
        encoded
    }
}

/// Output geometry, color space, gamut policy and dithering for [`render_display`].
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct DisplayOutput {
    pub geometry: OutputGeometry,
    pub color_space: DisplayColorSpace,
    pub output_policy: OutputPolicy,
    pub dithering: DitherMode,
}

impl DisplayOutput {
    /// Undithered sRGB output with `geometry` and `output_policy`.
    #[must_use]
    pub const fn srgb(geometry: OutputGeometry, output_policy: OutputPolicy) -> Self {
        Self {
            geometry,
            color_space: DisplayColorSpace::SRGB,
            output_policy,
            dithering: DitherMode::None,
        }
    }
}

/// Convert linear Rec.2020 to display-encoded `T` (`u8`, `u16`, or `f32`),
/// applying `output.geometry`, gamut mapping, transfer encoding and (for
/// integer outputs) deterministic quantization and dithering.
pub fn render_display<T: OutputSample>(
    image: &LinearRgbImage<f32>,
    output: &DisplayOutput,
    cancellation: &CancellationToken,
) -> Result<(DisplayRgbImage<T>, GamutMappingDiagnostics), PipelineError> {
    let geometry = output.geometry;
    let color_space = output.color_space;
    let output_policy = output.output_policy;
    let dithering = output.dithering;
    let (output_width, output_height) = geometry.output_dimensions();
    let span = tracing::info_span!(
        "cpu.output_conversion",
        width = image.width(),
        height = image.height(),
        bit_depth = T::BIT_DEPTH,
        output_width,
        output_height
    );
    let _guard = span.enter();
    cancellation.checkpoint()?;
    require_space(image, LinearRgbSpace::Rec2020D65)?;
    let row_stride = output_width.checked_mul(3).ok_or_else(|| {
        invalid_dimensions(output_width, output_height, 0, "RGB stride overflowed")
    })?;
    let elements = row_stride.checked_mul(output_height).ok_or_else(|| {
        invalid_dimensions(
            output_width,
            output_height,
            row_stride,
            "RGB sample count overflowed",
        )
    })?;
    let mut buffer = T::allocate_zeroed(elements)?;
    let transform = DisplayOutputTransform::new(color_space.primaries);
    let diagnostics = buffer
        .par_chunks_mut(row_stride)
        .enumerate()
        .try_fold(
            GamutMappingDiagnostics::default,
            |mut diagnostics, (output_y, output_row)| -> Result<_, PipelineError> {
                cancellation.checkpoint()?;
                for (output_x, destination) in
                    output_row.as_chunks_mut::<3>().0.iter_mut().enumerate()
                {
                    let source =
                        geometry.sample_rgb(image.data(), image.row_stride(), output_x, output_y);
                    let (encoded, status) =
                        transform.encode([source[0], source[1], source[2]], output_policy);
                    diagnostics.record(status);
                    let dither = if T::USES_DITHER {
                        quantization_dither(dithering, output_x, output_y)
                    } else {
                        0.0
                    };
                    for (encoded, slot) in encoded.into_iter().zip(destination) {
                        *slot = T::from_encoded(encoded, dither);
                    }
                }
                Ok(diagnostics)
            },
        )
        .try_reduce(GamutMappingDiagnostics::default, |left, right| {
            Ok(left.merge(right))
        })?;
    cancellation.checkpoint()?;
    let image = DisplayRgbImage::new(output_width, output_height, row_stride, color_space, buffer)
        .map_err(PipelineError::from)?;
    Ok((image, diagnostics))
}

/// Convert linear Rec.2020 to clipped, transfer-encoded sRGB8 while physically
/// applying the requested EXIF orientation. Quantization uses nearest code value.
pub fn render_display_srgb8(
    image: &LinearRgbImage<f32>,
    orientation: Orientation,
    output_policy: OutputPolicy,
) -> Result<DisplayRgbImage<u8>, PipelineError> {
    let geometry = OutputGeometry::new(image.width(), image.height(), orientation, None)?;
    render_display(
        image,
        &DisplayOutput::srgb(geometry, output_policy),
        &CancellationToken::new(),
    )
    .map(|(image, _)| image)
}

#[inline(always)]
pub(in crate::cpu) fn quantization_dither(mode: DitherMode, x: usize, y: usize) -> f32 {
    const BAYER_8X8: [[u8; 8]; 8] = [
        [0, 32, 8, 40, 2, 34, 10, 42],
        [48, 16, 56, 24, 50, 18, 58, 26],
        [12, 44, 4, 36, 14, 46, 6, 38],
        [60, 28, 52, 20, 62, 30, 54, 22],
        [3, 35, 11, 43, 1, 33, 9, 41],
        [51, 19, 59, 27, 49, 17, 57, 25],
        [15, 47, 7, 39, 13, 45, 5, 37],
        [63, 31, 55, 23, 61, 29, 53, 21],
    ];
    match mode {
        DitherMode::None => 0.0,
        DitherMode::Ordered8x8 => (f32::from(BAYER_8X8[y & 7][x & 7]) + 0.5) / 64.0 - 0.5,
    }
}
