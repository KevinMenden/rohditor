//! Full-resolution gain-map export: the SDR base, the HDR rendition, and the gain map between
//! them.
//!
//! v1 renders the recipe twice, once as the normal 8-bit SDR export and once as the
//! extended-range rendition ([`CpuPipeline::render_extended_export`]), and then divides the
//! second by the *decoded* base, so a viewer that applies the map to the base it actually
//! shows gets the HDR rendition back. Sharing the base preparation between the two renders is
//! a later optimisation. The GPU export path renders both renditions itself and shares the
//! last step, [`gain_map_export_image`].

use std::time::{Duration, Instant};

use rayon::prelude::*;
use rohditor_color::srgb_to_linear_srgb;
use rohditor_edit::EditRecipe;
use rohditor_gainmap::{
    GainMapImage, GainMapMetadata, GainMapParams, LinearRgbView, P3_LUMA_WEIGHTS,
    SRGB_LUMA_WEIGHTS, compute_gain_map,
};
use rohditor_image::{DisplayRgbImage, ExtendedLinearRgbImage, RgbPrimaries};
use rohditor_optics::OpticsProvenance;
use rohditor_raw::RawFrame;

use super::render::CpuPipeline;
use super::types::RenderOptions;
use crate::export::GainMapExportImage;
use crate::highlight::HighlightDiagnostics;
use crate::{
    CancellationToken, DitherMode, ExportColorSpace, ExportImage, GamutMappingDiagnostics,
    MemoryEstimate, OutputBitDepth, OutputSize, PipelineError, StageTimings,
};

/// Source rows converted to linear light at a time. Even, so every band but the last covers
/// whole 2x2 gain-map blocks and the band maps concatenate to the map of the whole image.
const BAND_ROWS: usize = 256;

/// A gain-map export ready for [`crate::export_gain_map_image`], with the diagnostics of the
/// SDR base render.
#[derive(Debug)]
pub struct GainMapRenderResult {
    pub image: GainMapExportImage,
    /// Stage timings of the SDR base render.
    pub timings: StageTimings,
    /// Stage timings of the HDR rendition.
    pub hdr_timings: StageTimings,
    /// Time spent computing the gain map from the two renders.
    pub gain_map_time: Duration,
    pub highlight_diagnostics: HighlightDiagnostics,
    pub detail: Option<crate::DetailProvenance>,
    /// Gamut mapping of the SDR base.
    pub output_gamut_diagnostics: GamutMappingDiagnostics,
    pub optics_provenance: Option<OpticsProvenance>,
    /// Peak estimate: the HDR rendition's render (the larger of the two, with f32 output) plus
    /// the 8-bit base, which is held through it. The 256-row linear band of the gain-map step is
    /// left out.
    pub memory: MemoryEstimate,
}

impl CpuPipeline {
    /// Render the 8-bit SDR base of `recipe`, its extended-range rendition up to
    /// `headroom_log2` stops above diffuse white, and the single-channel, half-resolution gain
    /// map between them, all in `color_space`.
    ///
    /// Not cancellable yet, like [`Self::render_export`]: an export worker that needs to stop it
    /// must wait for it to finish.
    ///
    /// # Errors
    ///
    /// Fails like [`Self::render_export`] and [`Self::render_extended_export`], and when the
    /// headroom is not a finite, positive number of stops.
    #[allow(clippy::too_many_arguments)]
    pub fn render_gain_map_export(
        &self,
        frame: &RawFrame,
        recipe: &EditRecipe,
        options: RenderOptions,
        dithering: DitherMode,
        size: OutputSize,
        color_space: ExportColorSpace,
        headroom_log2: f32,
    ) -> Result<GainMapRenderResult, PipelineError> {
        let headroom = linear_headroom(headroom_log2)?;
        let sdr = self.render_export(
            frame,
            recipe,
            options,
            OutputBitDepth::Eight,
            dithering,
            size,
            None,
            color_space,
        )?;
        let ExportImage::Rgb8(base) = sdr.image else {
            unreachable!("an 8-bit export renders 8-bit samples")
        };
        let primaries = color_space.display().primaries;
        let hdr = self.render_extended_export(frame, recipe, options, primaries, headroom, size)?;

        let base_bytes = base.data().len();
        let mut memory = hdr.memory;
        memory.display_rgb_bytes = memory.display_rgb_bytes.saturating_add(base_bytes);
        memory.estimated_peak_bytes = memory.estimated_peak_bytes.saturating_add(base_bytes);

        let started = Instant::now();
        let image =
            gain_map_export_image(base, &hdr.image, headroom_log2, &CancellationToken::new())?;
        let gain_map_time = started.elapsed();

        Ok(GainMapRenderResult {
            image,
            timings: sdr.timings,
            hdr_timings: hdr.timings,
            gain_map_time,
            highlight_diagnostics: sdr.highlight_diagnostics,
            detail: sdr.detail,
            output_gamut_diagnostics: sdr.output_gamut_diagnostics,
            optics_provenance: sdr.optics_provenance,
            memory,
        })
    }
}

/// The linear headroom (diffuse white is 1.0) of a gain-map export `headroom_log2` stops above
/// diffuse white.
///
/// # Errors
///
/// Fails when the headroom is not a finite, positive number of stops.
pub fn linear_headroom(headroom_log2: f32) -> Result<f32, PipelineError> {
    let headroom = headroom_log2.exp2();
    // Also rejects NaN, which `<=` alone would let through.
    if headroom_log2.is_nan() || headroom_log2 <= 0.0 {
        return Err(PipelineError::InvalidHeadroom { headroom });
    }
    crate::rendering::validate_headroom(headroom)?;
    Ok(headroom)
}

/// The gain-map export of an 8-bit SDR `base` and the extended-range rendition `hdr` of the
/// same recipe, rendered up to `headroom_log2` stops by either pipeline: the CPU reference or
/// the GPU export path. Both must have the same size and primaries.
///
/// # Errors
///
/// Fails when the renditions do not match, when the headroom is unusable, or when cancelled.
pub fn gain_map_export_image(
    base: DisplayRgbImage<u8>,
    hdr: &ExtendedLinearRgbImage<f32>,
    headroom_log2: f32,
    cancellation: &CancellationToken,
) -> Result<GainMapExportImage, PipelineError> {
    linear_headroom(headroom_log2)?;
    let params = GainMapParams {
        luma_weights: luma_weights(base.color_space().primaries),
        max_boost_log2: headroom_log2,
        hdr_headroom_log2: headroom_log2,
        ..GainMapParams::default()
    };
    let (gain_map, metadata) = gain_map_from_base(&base, hdr, &params, cancellation)?;
    Ok(GainMapExportImage {
        base,
        gain_map,
        metadata,
    })
}

const fn luma_weights(primaries: RgbPrimaries) -> [f32; 3] {
    match primaries {
        RgbPrimaries::Srgb => SRGB_LUMA_WEIGHTS,
        RgbPrimaries::DisplayP3 => P3_LUMA_WEIGHTS,
    }
}

/// Computes the gain map of `hdr` over the 8-bit `base` as a viewer decodes it.
///
/// The base is linearised one band of [`BAND_ROWS`] rows at a time, so no full-resolution
/// float copy of it is ever held next to the HDR rendition.
pub(crate) fn gain_map_from_base(
    base: &DisplayRgbImage<u8>,
    hdr: &ExtendedLinearRgbImage<f32>,
    params: &GainMapParams,
    cancellation: &CancellationToken,
) -> Result<(GainMapImage, GainMapMetadata), PipelineError> {
    let (width, height) = (base.width(), base.height());
    if (hdr.width(), hdr.height()) != (width, height)
        || hdr.primaries() != base.color_space().primaries
    {
        return Err(PipelineError::GainMap {
            reason: format!(
                "the {}x{} {} HDR rendition does not match the {width}x{height} {} base",
                hdr.width(),
                hdr.height(),
                hdr.primaries().description(),
                base.color_space().description()
            ),
        });
    }
    debug_assert_eq!(BAND_ROWS % params.downsample, 0);
    let decode = srgb_decode_table();
    let row_samples = width * 3;
    let is_cancelled = || cancellation.is_cancelled();
    let mut linear = Vec::new();
    let mut map = Vec::new();
    let mut metadata = None;
    for first in (0..height).step_by(BAND_ROWS) {
        let rows = BAND_ROWS.min(height - first);
        linear.resize(rows * row_samples, 0.0);
        linear
            .par_chunks_mut(row_samples)
            .enumerate()
            .for_each(|(y, out)| {
                let start = (first + y) * base.row_stride();
                let codes = &base.data()[start..start + row_samples];
                for (out, code) in out.iter_mut().zip(codes) {
                    *out = decode[usize::from(*code)];
                }
            });
        let hdr_start = first * hdr.row_stride();
        let hdr_band = band(hdr, hdr_start, rows, row_samples)?;
        let sdr = LinearRgbView::new(width, rows, &linear)?;
        let hdr = LinearRgbView::new(width, rows, &hdr_band)?;
        let (band_map, band_metadata) = compute_gain_map(&sdr, &hdr, params, &is_cancelled)?;
        map.extend_from_slice(band_map.data());
        metadata = Some(band_metadata);
    }
    let metadata = metadata.ok_or_else(|| PipelineError::GainMap {
        reason: "the base image is empty".to_owned(),
    })?;
    let map_width = width.div_ceil(params.downsample);
    let map_height = height.div_ceil(params.downsample);
    Ok((GainMapImage::new(map_width, map_height, 1, map)?, metadata))
}

/// The HDR rows of one band without row padding, borrowed when the image has none.
fn band<'a>(
    hdr: &'a ExtendedLinearRgbImage<f32>,
    start: usize,
    rows: usize,
    row_samples: usize,
) -> Result<std::borrow::Cow<'a, [f32]>, PipelineError> {
    let stride = hdr.row_stride();
    if stride == row_samples {
        return Ok(std::borrow::Cow::Borrowed(
            &hdr.data()[start..start + rows * row_samples],
        ));
    }
    let mut packed = Vec::new();
    packed
        .try_reserve_exact(rows * row_samples)
        .map_err(|_| PipelineError::Allocation {
            elements: rows * row_samples,
        })?;
    for y in 0..rows {
        let row = start + y * stride;
        packed.extend_from_slice(&hdr.data()[row..row + row_samples]);
    }
    Ok(std::borrow::Cow::Owned(packed))
}

/// Linear light of every 8-bit code under the sRGB transfer (shared by sRGB and Display P3).
fn srgb_decode_table() -> [f32; 256] {
    std::array::from_fn(|code| srgb_to_linear_srgb(code as f32 / 255.0))
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use rohditor_gainmap::apply_gain_map;
    use rohditor_image::DisplayColorSpace;

    use super::*;

    /// An asymmetric (odd-sized) base and an HDR rendition with a bright patch in one corner.
    fn fixture(width: usize, height: usize) -> (DisplayRgbImage<u8>, ExtendedLinearRgbImage<f32>) {
        let mut codes = Vec::with_capacity(width * height * 3);
        let mut hdr = Vec::with_capacity(width * height * 3);
        let decode = srgb_decode_table();
        for y in 0..height {
            for x in 0..width {
                let code = [(x * 7 % 256) as u8, (y * 3 % 256) as u8, 128];
                codes.extend_from_slice(&code);
                let boost = if x < width / 3 && y > height / 2 {
                    4.0
                } else {
                    1.0
                };
                hdr.extend(code.map(|c| decode[usize::from(c)] * boost));
            }
        }
        let base = DisplayRgbImage::new(
            width,
            height,
            width * 3,
            DisplayColorSpace::DISPLAY_P3,
            codes,
        )
        .unwrap();
        let hdr = ExtendedLinearRgbImage::new(
            width,
            height,
            width * 3,
            RgbPrimaries::DisplayP3,
            8.0,
            hdr,
        )
        .unwrap();
        (base, hdr)
    }

    #[test]
    fn banded_map_matches_the_map_of_the_whole_image() {
        // 600 rows span three bands, the last one partial and odd.
        let (width, height) = (37, 2 * BAND_ROWS + 89);
        let (base, hdr) = fixture(width, height);
        let params = GainMapParams::default();
        let (map, metadata) =
            gain_map_from_base(&base, &hdr, &params, &CancellationToken::new()).unwrap();

        let decode = srgb_decode_table();
        let linear: Vec<f32> = base
            .data()
            .iter()
            .map(|c| decode[usize::from(*c)])
            .collect();
        let sdr = LinearRgbView::new(width, height, &linear).unwrap();
        let whole = LinearRgbView::new(width, height, hdr.data()).unwrap();
        let (expected, expected_metadata) =
            compute_gain_map(&sdr, &whole, &params, &|| false).unwrap();
        assert_eq!((map.width(), map.height()), (19, BAND_ROWS + 45));
        assert_eq!(map.data(), expected.data());
        assert_eq!(metadata, expected_metadata);
    }

    #[test]
    fn the_map_restores_the_bright_patch_only() {
        let (width, height) = (31, 21);
        let (base, hdr) = fixture(width, height);
        let (map, metadata) = gain_map_from_base(
            &base,
            &hdr,
            &GainMapParams::default(),
            &CancellationToken::new(),
        )
        .unwrap();
        let decode = srgb_decode_table();
        let linear: Vec<f32> = base
            .data()
            .iter()
            .map(|c| decode[usize::from(*c)])
            .collect();
        let view = LinearRgbView::new(width, height, &linear).unwrap();
        let restored = apply_gain_map(&view, &map, &metadata, 3.0, &|| false).unwrap();
        // Well inside the patch (bottom left) and well outside it (top right).
        let luma = |data: &[f32], x: usize, y: usize| {
            let i = (y * width + x) * 3;
            data[i..i + 3]
                .iter()
                .zip(P3_LUMA_WEIGHTS)
                .map(|(v, w)| v * w)
                .sum::<f32>()
        };
        let (inside, outside) = ((2, height - 3), (width - 3, 2));
        let ratio = luma(&restored, inside.0, inside.1) / luma(&linear, inside.0, inside.1);
        assert!((ratio - 4.0).abs() < 0.25, "patch boost {ratio}");
        let ratio = luma(&restored, outside.0, outside.1) / luma(&linear, outside.0, outside.1);
        assert!((ratio - 1.0).abs() < 0.02, "background boost {ratio}");
    }

    #[test]
    fn mismatched_renditions_are_rejected() {
        let (base, _) = fixture(8, 6);
        let (_, hdr) = fixture(8, 7);
        let error = gain_map_from_base(
            &base,
            &hdr,
            &GainMapParams::default(),
            &CancellationToken::new(),
        )
        .unwrap_err();
        assert!(matches!(error, PipelineError::GainMap { .. }), "{error}");
    }

    #[test]
    fn cancellation_stops_the_map() {
        let (base, hdr) = fixture(8, 6);
        let token = CancellationToken::new();
        token.cancel();
        let error = gain_map_from_base(&base, &hdr, &GainMapParams::default(), &token).unwrap_err();
        assert!(matches!(error, PipelineError::Cancelled));
    }
}
