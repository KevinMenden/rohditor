//! Statistics of a rendered photo, in the coarse form an agent reads: histograms in a few
//! bins, clipped pixels, means and luminance percentiles.
//!
//! Values are 8-bit display levels (0 to 255) of the sRGB render; shares are percent of the
//! pixels. Luminance is the Rec. 709 weighting of the display values, as in the editor's
//! histogram.

use rohditor_core::Histogram;
use schemars::JsonSchema;
use serde::Serialize;

/// How many bins each histogram is reduced to. Bin `i` covers levels `16 i` to `16 i + 15`.
pub const STATS_BINS: usize = 16;

/// The luminance percentiles reported, as fractions.
const PERCENTILES: [(f32, &str); 7] = [
    (0.01, "p1"),
    (0.05, "p5"),
    (0.25, "p25"),
    (0.50, "p50"),
    (0.75, "p75"),
    (0.95, "p95"),
    (0.99, "p99"),
];

#[derive(Debug, Clone, PartialEq, Serialize, JsonSchema)]
pub struct PhotoStats {
    /// Width and height of the render the statistics were taken from.
    pub width: usize,
    pub height: usize,
    /// Percent of the pixels in each of the 16 bins (levels 0-15, 16-31, ..., 240-255).
    pub histograms: Histograms,
    /// Percent of the pixels whose channel is 0.
    pub shadows_clipped_percent: Channels,
    /// Percent of the pixels whose channel is 255.
    pub highlights_clipped_percent: Channels,
    /// Mean level (0 to 255).
    pub mean: Levels,
    /// Luminance level (0 to 255) below which the given percent of the pixels lie.
    pub luminance_percentiles: Vec<Percentile>,
}

#[derive(Debug, Clone, PartialEq, Serialize, JsonSchema)]
pub struct Histograms {
    pub luminance: Vec<f64>,
    pub red: Vec<f64>,
    pub green: Vec<f64>,
    pub blue: Vec<f64>,
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize, JsonSchema)]
pub struct Channels {
    pub red: f64,
    pub green: f64,
    pub blue: f64,
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize, JsonSchema)]
pub struct Levels {
    pub luminance: f64,
    pub red: f64,
    pub green: f64,
    pub blue: f64,
}

#[derive(Debug, Clone, PartialEq, Serialize, JsonSchema)]
pub struct Percentile {
    /// `p1`, `p5`, `p25`, `p50` (the median), `p75`, `p95` or `p99`.
    pub percentile: String,
    pub level: u8,
}

impl PhotoStats {
    /// The statistics of a render of `width` by `height` pixels with this histogram.
    #[must_use]
    pub fn new(width: usize, height: usize, histogram: &Histogram) -> Self {
        let pixels = histogram.luminance.iter().sum::<u64>();
        let channels = |counts: [u64; 3]| Channels {
            red: percent(counts[0], pixels),
            green: percent(counts[1], pixels),
            blue: percent(counts[2], pixels),
        };
        Self {
            width,
            height,
            histograms: Histograms {
                luminance: coarse_bins(&histogram.luminance, pixels),
                red: coarse_bins(&histogram.red, pixels),
                green: coarse_bins(&histogram.green, pixels),
                blue: coarse_bins(&histogram.blue, pixels),
            },
            shadows_clipped_percent: channels(histogram.shadow_clipped),
            highlights_clipped_percent: channels(histogram.highlight_clipped),
            mean: Levels {
                luminance: mean_level(&histogram.luminance, pixels),
                red: mean_level(&histogram.red, pixels),
                green: mean_level(&histogram.green, pixels),
                blue: mean_level(&histogram.blue, pixels),
            },
            luminance_percentiles: PERCENTILES
                .iter()
                .map(|&(fraction, name)| Percentile {
                    percentile: name.to_owned(),
                    level: histogram.luminance_percentile(fraction),
                })
                .collect(),
        }
    }
}

/// The 256 levels summed into [`STATS_BINS`] bins, in percent of `pixels`.
fn coarse_bins(counts: &[u64; 256], pixels: u64) -> Vec<f64> {
    counts
        .chunks(counts.len() / STATS_BINS)
        .map(|bin| percent(bin.iter().sum(), pixels))
        .collect()
}

fn mean_level(counts: &[u64; 256], pixels: u64) -> f64 {
    if pixels == 0 {
        return 0.0;
    }
    let total: u64 = (0..).zip(counts).map(|(level, count)| level * count).sum();
    round(total as f64 / pixels as f64, 1)
}

/// `count` in percent of `pixels`, to two decimals; 0 for an empty image.
fn percent(count: u64, pixels: u64) -> f64 {
    if pixels == 0 {
        return 0.0;
    }
    round(100.0 * count as f64 / pixels as f64, 2)
}

fn round(value: f64, decimals: i32) -> f64 {
    let scale = 10_f64.powi(decimals);
    (value * scale).round() / scale
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use rohditor_image::{DisplayColorSpace, DisplayRgbImage};

    use super::*;

    /// Four pixels: black, white, pure red and mid gray (128).
    fn stats() -> PhotoStats {
        let image = DisplayRgbImage::new(
            2,
            2,
            6,
            DisplayColorSpace::SRGB,
            vec![0, 0, 0, 255, 255, 255, 255, 0, 0, 128, 128, 128],
        )
        .unwrap();
        PhotoStats::new(2, 2, &Histogram::from_display_rgb8(&image))
    }

    #[test]
    fn histograms_hold_every_pixel_in_coarse_bins() {
        let stats = stats();
        for bins in [
            &stats.histograms.luminance,
            &stats.histograms.red,
            &stats.histograms.green,
            &stats.histograms.blue,
        ] {
            assert_eq!(bins.len(), STATS_BINS);
            assert!((bins.iter().sum::<f64>() - 100.0).abs() < 1e-9);
        }
        // Red: 0, 255, 255 and 128 fall in bins 0, 15, 15 and 8.
        assert_eq!(stats.histograms.red[0], 25.0);
        assert_eq!(stats.histograms.red[8], 25.0);
        assert_eq!(stats.histograms.red[15], 50.0);
        // Pure red has luminance 54 (bin 3).
        assert_eq!(stats.histograms.luminance[3], 25.0);
    }

    #[test]
    fn clipping_means_and_percentiles_follow_the_pixels() {
        let stats = stats();
        assert_eq!(
            stats.shadows_clipped_percent,
            Channels {
                red: 25.0,
                green: 50.0,
                blue: 50.0
            }
        );
        assert_eq!(
            stats.highlights_clipped_percent,
            Channels {
                red: 50.0,
                green: 25.0,
                blue: 25.0
            }
        );
        // (0 + 255 + 255 + 128) / 4 and (0 + 255 + 54 + 128) / 4.
        assert_eq!(stats.mean.red, 159.5);
        assert_eq!(stats.mean.luminance, 109.3);
        let level = |name: &str| {
            let found = stats
                .luminance_percentiles
                .iter()
                .find(|p| p.percentile == name);
            found.unwrap().level
        };
        assert_eq!(level("p1"), 0);
        assert_eq!(level("p50"), 54);
        assert_eq!(level("p99"), 128);
    }

    #[test]
    fn an_empty_histogram_gives_zeros_instead_of_nan() {
        let stats = PhotoStats::new(0, 0, &Histogram::default());
        assert!(stats.histograms.luminance.iter().all(|&bin| bin == 0.0));
        assert_eq!(stats.mean.luminance, 0.0);
    }
}
