//! Which pixels of the extended-range (HDR) rendition exceed diffuse white, and by how many
//! stops.
//!
//! Like [`Histogram`] and [`ClippingMask`], [`HeadroomMap`] is transient render analysis: it
//! never reaches the recipe or an export. A pixel's stops above diffuse white (1.0) are measured
//! from its brightest display-linear channel (`max(R, G, B)`), matching the channel-peak headroom
//! ceiling enforced by the extended output stage, and quantized at [`HEADROOM_STOP_SCALE`] steps
//! per stop.
//!
//! [`Histogram`]: crate::Histogram
//! [`ClippingMask`]: crate::ClippingMask

use rohditor_image::ExtendedLinearRgbImage;

use crate::PipelineError;

/// Resolution of [`HeadroomMap`] in codes per stop above diffuse white.
///
/// Sixty steps per stop puts the whole-stop boundaries (1, 2, 3, 4 stops) on exact integer
/// codes (`60`, `120`, `180`, `240`) while keeping fine resolution for gradients inside one `u8`.
pub const HEADROOM_STOP_SCALE: f32 = 60.0;

/// Tolerate tiny matrix rounding error around diffuse white (1.0) so SDR white pixels are never
/// flagged as exceeding diffuse white.
const DIFFUSE_WHITE_EPSILON: f32 = 1.0e-3;

/// Quantize one extended-linear display RGB pixel into its stops above diffuse white.
///
/// Returns `0` for pixels at or below diffuse white (`<= 1.0 + DIFFUSE_WHITE_EPSILON`), `NaN`, or
/// negative values; positive values above diffuse white map to `1..=255` at
/// [`HEADROOM_STOP_SCALE`] codes per stop, clamped to `headroom_stops`.
#[must_use]
pub(crate) fn encode_headroom_pixel(rgb: [f32; 3], headroom_stops: f32) -> u8 {
    let peak = rgb
        .into_iter()
        .map(|value| if value.is_nan() { 0.0 } else { value })
        .fold(0.0_f32, f32::max);
    if peak <= 1.0 + DIFFUSE_WHITE_EPSILON || !headroom_stops.is_finite() || headroom_stops <= 0.0 {
        return 0;
    }
    let stops = if peak.is_infinite() {
        headroom_stops
    } else {
        peak.log2().clamp(0.0, headroom_stops)
    };
    if stops <= 0.0 {
        return 0;
    }
    (stops * HEADROOM_STOP_SCALE).ceil().clamp(1.0, 255.0) as u8
}

/// Per-pixel headroom indicator map of a rendered image, row-major without padding.
///
/// Each byte encodes how many stops above diffuse white (`1.0`) the pixel's extended-range
/// rendition reaches: `0` means SDR range (at or below diffuse white), and `1..=255` represent
/// positive headroom quantized by [`HEADROOM_STOP_SCALE`] steps per stop up to `headroom_stops`.
#[derive(Debug, Clone, PartialEq)]
pub struct HeadroomMap {
    width: usize,
    height: usize,
    headroom_stops: f32,
    data: Vec<u8>,
}

impl HeadroomMap {
    pub(crate) fn new(
        width: usize,
        height: usize,
        headroom_stops: f32,
        data: Vec<u8>,
    ) -> Result<Self, PipelineError> {
        if width == 0 || height == 0 {
            return Err(PipelineError::InvalidDimensions {
                width,
                height,
                row_stride: width,
                reason: "dimensions must be non-zero".to_owned(),
            });
        }
        let expected =
            width
                .checked_mul(height)
                .ok_or_else(|| PipelineError::InvalidDimensions {
                    width,
                    height,
                    row_stride: width,
                    reason: "headroom map pixel count overflowed".to_owned(),
                })?;
        if data.len() != expected {
            return Err(PipelineError::InvalidDimensions {
                width,
                height,
                row_stride: width,
                reason: format!(
                    "headroom map buffer has {} bytes, expected {expected}",
                    data.len()
                ),
            });
        }
        if !headroom_stops.is_finite() || headroom_stops < 0.0 {
            return Err(PipelineError::InvalidHeadroom {
                headroom: headroom_stops.exp2(),
            });
        }
        Ok(Self {
            width,
            height,
            headroom_stops,
            data,
        })
    }

    /// Build a headroom map from an already-rendered [`ExtendedLinearRgbImage`], skipping any
    /// row-stride padding.
    #[must_use]
    pub fn from_extended_linear(image: &ExtendedLinearRgbImage<f32>) -> Self {
        let headroom_stops = image.headroom().max(1.0).log2();
        let width = image.width();
        let height = image.height();
        let mut data = Vec::with_capacity(width * height);
        for row in image.data().chunks(image.row_stride()).take(height) {
            data.extend(
                row[..width * 3]
                    .as_chunks::<3>()
                    .0
                    .iter()
                    .map(|&pixel| encode_headroom_pixel(pixel, headroom_stops)),
            );
        }
        Self {
            width,
            height,
            headroom_stops,
            data,
        }
    }

    #[must_use]
    pub const fn width(&self) -> usize {
        self.width
    }

    #[must_use]
    pub const fn height(&self) -> usize {
        self.height
    }

    /// Headroom ceiling the map was rendered for, in stops above diffuse white.
    #[must_use]
    pub const fn headroom_stops(&self) -> f32 {
        self.headroom_stops
    }

    /// Quantized headroom codes in row-major order, `width * height` entries.
    #[must_use]
    pub fn data(&self) -> &[u8] {
        &self.data
    }

    /// Decode a quantized code back into stops above diffuse white.
    #[must_use]
    pub fn stops_above_white(code: u8) -> f32 {
        f32::from(code) / HEADROOM_STOP_SCALE
    }

    /// Whether any pixel exceeds diffuse white.
    #[must_use]
    pub fn has_hdr_pixels(&self) -> bool {
        self.data.iter().any(|&code| code > 0)
    }
}

#[cfg(test)]
mod tests {
    use rohditor_image::{ExtendedLinearRgbImage, RgbPrimaries};

    use super::{HEADROOM_STOP_SCALE, HeadroomMap, encode_headroom_pixel};

    #[test]
    fn pixels_at_or_below_diffuse_white_encode_to_zero() {
        for pixel in [
            [0.0, 0.0, 0.0],
            [-0.5, 0.2, 0.9],
            [1.0, 1.0, 1.0],
            [1.0005, 0.9, 0.8],
            [f32::NAN, -1.0, 0.5],
        ] {
            assert_eq!(encode_headroom_pixel(pixel, 4.0), 0, "{pixel:?}");
        }
    }

    #[test]
    fn whole_stops_land_on_exact_codes_for_neutral_and_single_channel_pixels() {
        for (value, expected) in [(2.0_f32, 60_u8), (4.0, 120), (8.0, 180), (16.0, 240)] {
            assert_eq!(encode_headroom_pixel([value; 3], 4.0), expected);
            assert_eq!(encode_headroom_pixel([value, 0.2, 0.1], 4.0), expected);
            assert_eq!(encode_headroom_pixel([0.1, value, 0.2], 4.0), expected);
            assert_eq!(encode_headroom_pixel([0.1, 0.2, value], 4.0), expected);
            assert!((HeadroomMap::stops_above_white(expected) - value.log2()).abs() < 1.0e-6);
        }
        assert_eq!(HEADROOM_STOP_SCALE, 60.0);
    }

    #[test]
    fn values_above_headroom_and_infinity_clamp_to_headroom_stops() {
        assert_eq!(encode_headroom_pixel([16.0; 3], 2.0), 120);
        assert_eq!(encode_headroom_pixel([f32::INFINITY, 0.5, 0.5], 3.0), 180);
        assert_eq!(encode_headroom_pixel([2.0; 3], 0.0), 0);
        assert_eq!(encode_headroom_pixel([2.0; 3], f32::NAN), 0);
    }

    #[test]
    fn from_extended_linear_skips_row_stride_padding() {
        // 5x3 image with row_stride = 18 (15 visible samples + 3 padding samples filled with 16.0).
        let width = 5;
        let height = 3;
        let row_stride = 18;
        let mut data = Vec::with_capacity(row_stride * height);
        for y in 0..height {
            for x in 0..width {
                let sample = if x == 0 && y == 0 {
                    0.5
                } else if x == 4 && y == 2 {
                    8.0
                } else {
                    2.0
                };
                data.extend_from_slice(&[sample, 0.2, 0.1]);
            }
            data.extend_from_slice(&[16.0, 16.0, 16.0]);
        }
        let image =
            ExtendedLinearRgbImage::new(width, height, row_stride, RgbPrimaries::Srgb, 16.0, data)
                .expect("extended linear image");
        let map = HeadroomMap::from_extended_linear(&image);
        assert_eq!((map.width(), map.height()), (5, 3));
        assert!((map.headroom_stops() - 4.0).abs() < 1.0e-6);
        assert!(map.has_hdr_pixels());
        assert_eq!(map.data().len(), 15);
        assert_eq!(map.data()[0], 0);
        assert_eq!(map.data()[1], 60);
        assert_eq!(map.data()[14], 180);
        assert!(map.data().iter().all(|&code| code <= 180));
    }
}
