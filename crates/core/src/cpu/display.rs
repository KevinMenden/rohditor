//! Orientation-aware display conversion and deterministic quantization.

use rayon::prelude::*;
use rohditor_image::{
    DisplayColorSpace, DisplayRgbImage, LinearRgbImage, LinearRgbSpace, Orientation,
    allocate_zeroed_u8, allocate_zeroed_u16,
};

use super::common::{invalid_dimensions, require_space};
use crate::color::DisplayOutputTransform;
use crate::{
    CancellationToken, DitherMode, GamutMappingDiagnostics, OutputGeometry, OutputPolicy,
    PipelineError,
};

/// Convert linear Rec.2020 to clipped, transfer-encoded sRGB8 while physically
/// applying the requested EXIF orientation. Quantization uses nearest code value.
pub fn render_display_srgb8(
    image: &LinearRgbImage<f32>,
    orientation: Orientation,
    output_policy: OutputPolicy,
) -> Result<DisplayRgbImage<u8>, PipelineError> {
    render_display_srgb8_dithered(image, orientation, output_policy, DitherMode::None)
}

/// Convert through an already-resolved output geometry. This is the pipeline
/// entry point for recipe-aware orientation and user crop output.
pub fn render_display_srgb8_with_geometry(
    image: &LinearRgbImage<f32>,
    geometry: OutputGeometry,
    output_policy: OutputPolicy,
) -> Result<DisplayRgbImage<u8>, PipelineError> {
    render_display_srgb8_dithered_with_geometry(image, geometry, output_policy, DitherMode::None)
}

/// Convert linear Rec.2020 to clipped, transfer-encoded sRGB8 with explicit
/// deterministic output dithering.
pub fn render_display_srgb8_dithered(
    image: &LinearRgbImage<f32>,
    orientation: Orientation,
    output_policy: OutputPolicy,
    dithering: DitherMode,
) -> Result<DisplayRgbImage<u8>, PipelineError> {
    let geometry = OutputGeometry::new(image.width(), image.height(), orientation, None)?;
    render_display_srgb8_dithered_with_geometry(image, geometry, output_policy, dithering)
}

pub(crate) fn render_display_srgb8_cancellable_with_geometry(
    image: &LinearRgbImage<f32>,
    geometry: OutputGeometry,
    output_policy: OutputPolicy,
    cancellation: &CancellationToken,
) -> Result<(DisplayRgbImage<u8>, GamutMappingDiagnostics), PipelineError> {
    render_display_srgb8_dithered_cancellable_with_geometry(
        image,
        geometry,
        output_policy,
        DitherMode::None,
        cancellation,
    )
}

pub fn render_display_srgb8_dithered_with_geometry(
    image: &LinearRgbImage<f32>,
    geometry: OutputGeometry,
    output_policy: OutputPolicy,
    dithering: DitherMode,
) -> Result<DisplayRgbImage<u8>, PipelineError> {
    render_display_srgb8_dithered_cancellable_with_geometry(
        image,
        geometry,
        output_policy,
        dithering,
        &CancellationToken::new(),
    )
    .map(|(image, _)| image)
}

pub(crate) fn render_display_srgb8_dithered_with_geometry_and_diagnostics(
    image: &LinearRgbImage<f32>,
    geometry: OutputGeometry,
    output_policy: OutputPolicy,
    dithering: DitherMode,
) -> Result<(DisplayRgbImage<u8>, GamutMappingDiagnostics), PipelineError> {
    render_display_srgb8_dithered_cancellable_with_geometry(
        image,
        geometry,
        output_policy,
        dithering,
        &CancellationToken::new(),
    )
}

/// Convert linear Rec.2020 to Display P3 with the sRGB transfer, 8 bits per
/// sample. Out-of-gamut colors are mapped into the P3 gamut according to
/// `output_policy`.
pub fn render_display_p3_8_with_geometry(
    image: &LinearRgbImage<f32>,
    geometry: OutputGeometry,
    output_policy: OutputPolicy,
    dithering: DitherMode,
) -> Result<DisplayRgbImage<u8>, PipelineError> {
    render_display8_cancellable(
        image,
        geometry,
        DisplayColorSpace::DISPLAY_P3,
        output_policy,
        dithering,
        &CancellationToken::new(),
    )
    .map(|(image, _)| image)
}

/// 8-bit output in `color_space` with gamut-mapping diagnostics, for export.
pub(crate) fn render_display8_with_geometry_and_diagnostics(
    image: &LinearRgbImage<f32>,
    geometry: OutputGeometry,
    color_space: DisplayColorSpace,
    output_policy: OutputPolicy,
    dithering: DitherMode,
) -> Result<(DisplayRgbImage<u8>, GamutMappingDiagnostics), PipelineError> {
    render_display8_cancellable(
        image,
        geometry,
        color_space,
        output_policy,
        dithering,
        &CancellationToken::new(),
    )
}

fn render_display_srgb8_dithered_cancellable_with_geometry(
    image: &LinearRgbImage<f32>,
    geometry: OutputGeometry,
    output_policy: OutputPolicy,
    dithering: DitherMode,
    cancellation: &CancellationToken,
) -> Result<(DisplayRgbImage<u8>, GamutMappingDiagnostics), PipelineError> {
    render_display8_cancellable(
        image,
        geometry,
        DisplayColorSpace::SRGB,
        output_policy,
        dithering,
        cancellation,
    )
}

/// Shared 8-bit body for every supported display color space.
fn render_display8_cancellable(
    image: &LinearRgbImage<f32>,
    geometry: OutputGeometry,
    color_space: DisplayColorSpace,
    output_policy: OutputPolicy,
    dithering: DitherMode,
    cancellation: &CancellationToken,
) -> Result<(DisplayRgbImage<u8>, GamutMappingDiagnostics), PipelineError> {
    let span = tracing::info_span!(
        "cpu.output_conversion",
        width = image.width(),
        height = image.height(),
        bit_depth = 8,
        output_width = geometry.output_dimensions().0,
        output_height = geometry.output_dimensions().1
    );
    let _guard = span.enter();
    cancellation.checkpoint()?;
    require_space(image, LinearRgbSpace::Rec2020D65)?;
    let (output_width, output_height) = geometry.output_dimensions();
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
    let mut output = allocate_zeroed_u8(elements)?;
    let transform = DisplayOutputTransform::new(color_space.primaries);
    let diagnostics = output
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
                    for (encoded, output) in encoded.into_iter().zip(destination) {
                        let dither = quantization_dither(dithering, output_x, output_y);
                        *output = (encoded * 255.0 + dither).round().clamp(0.0, 255.0) as u8;
                    }
                }
                Ok(diagnostics)
            },
        )
        .try_reduce(GamutMappingDiagnostics::default, |left, right| {
            Ok(left.merge(right))
        })?;
    cancellation.checkpoint()?;
    let image = DisplayRgbImage::new(output_width, output_height, row_stride, color_space, output)
        .map_err(PipelineError::from)?;
    Ok((image, diagnostics))
}

/// Convert linear Rec.2020 directly to clipped, transfer-encoded sRGB16 while
/// physically applying the requested EXIF orientation.
pub fn render_display_srgb16(
    image: &LinearRgbImage<f32>,
    orientation: Orientation,
    output_policy: OutputPolicy,
    dithering: DitherMode,
) -> Result<DisplayRgbImage<u16>, PipelineError> {
    let geometry = OutputGeometry::new(image.width(), image.height(), orientation, None)?;
    render_display_srgb16_with_geometry(image, geometry, output_policy, dithering)
}

/// 16-bit counterpart to [`render_display_srgb8_with_geometry`].
pub fn render_display_srgb16_with_geometry(
    image: &LinearRgbImage<f32>,
    geometry: OutputGeometry,
    output_policy: OutputPolicy,
    dithering: DitherMode,
) -> Result<DisplayRgbImage<u16>, PipelineError> {
    render_display_srgb16_with_geometry_and_diagnostics(image, geometry, output_policy, dithering)
        .map(|(image, _)| image)
}

pub(crate) fn render_display_srgb16_with_geometry_and_diagnostics(
    image: &LinearRgbImage<f32>,
    geometry: OutputGeometry,
    output_policy: OutputPolicy,
    dithering: DitherMode,
) -> Result<(DisplayRgbImage<u16>, GamutMappingDiagnostics), PipelineError> {
    render_display16_with_geometry_and_diagnostics(
        image,
        geometry,
        DisplayColorSpace::SRGB,
        output_policy,
        dithering,
    )
}

/// 16-bit output in `color_space` with gamut-mapping diagnostics, for export.
pub(crate) fn render_display16_with_geometry_and_diagnostics(
    image: &LinearRgbImage<f32>,
    geometry: OutputGeometry,
    color_space: DisplayColorSpace,
    output_policy: OutputPolicy,
    dithering: DitherMode,
) -> Result<(DisplayRgbImage<u16>, GamutMappingDiagnostics), PipelineError> {
    let span = tracing::info_span!(
        "cpu.output_conversion",
        width = image.width(),
        height = image.height(),
        bit_depth = 16,
        output_width = geometry.output_dimensions().0,
        output_height = geometry.output_dimensions().1
    );
    let _guard = span.enter();
    require_space(image, LinearRgbSpace::Rec2020D65)?;
    let (output_width, output_height) = geometry.output_dimensions();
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
    let mut output = allocate_zeroed_u16(elements)?;
    let transform = DisplayOutputTransform::new(color_space.primaries);
    let diagnostics = output
        .par_chunks_mut(row_stride)
        .enumerate()
        .fold(
            GamutMappingDiagnostics::default,
            |mut diagnostics, (output_y, output_row)| {
                for (output_x, destination) in
                    output_row.as_chunks_mut::<3>().0.iter_mut().enumerate()
                {
                    let source =
                        geometry.sample_rgb(image.data(), image.row_stride(), output_x, output_y);
                    let (encoded, status) =
                        transform.encode([source[0], source[1], source[2]], output_policy);
                    diagnostics.record(status);
                    for (encoded, output) in encoded.into_iter().zip(destination) {
                        let dither = quantization_dither(dithering, output_x, output_y);
                        *output = (encoded * 65_535.0 + dither).round().clamp(0.0, 65_535.0) as u16;
                    }
                }
                diagnostics
            },
        )
        .reduce(
            GamutMappingDiagnostics::default,
            GamutMappingDiagnostics::merge,
        );
    let image = DisplayRgbImage::new(output_width, output_height, row_stride, color_space, output)
        .map_err(PipelineError::from)?;
    Ok((image, diagnostics))
}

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
