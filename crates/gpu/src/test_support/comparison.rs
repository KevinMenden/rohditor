//! One CPU/GPU comparison for every stage test.
//!
//! A [`Comparison`] measures the per-sample difference between a GPU result and its CPU
//! reference, for f32 planes and for 8/16-bit images alike, and keeps the statistics the
//! tests assert on: maximum, mean, 99th and 99.9th percentile, the number of samples over a
//! threshold, and where the worst sample is. Its assertions fail with one uniform report:
//! the stage and fixture (the label), the adapter, and those numbers.

use std::fmt;
use std::sync::OnceLock;

use rohditor_core::ExportImage;

use super::tolerances::Tolerance;
use crate::GpuDisplayReadback;

/// How the difference of one sample is measured.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) enum Measure {
    /// `|actual - expected|`.
    Absolute,
    /// `|actual - expected| / (1 + |expected|)`.
    Relative,
    /// `|actual - expected| / (absolute + relative * |expected|)`: the difference in units of a
    /// per-sample tolerance, so a sample is within the tolerance when this is at most 1.
    Tolerance { absolute: f64, relative: f64 },
    /// `|actual - expected| / (tolerance * max(|expected|, 1))`: a tolerance that is absolute
    /// below 1 and relative above it, again within it at most 1.
    MagnitudeTolerance(f64),
}

impl Measure {
    fn of(self, actual: f64, expected: f64) -> f64 {
        let difference = (actual - expected).abs();
        match self {
            Self::Absolute => difference,
            Self::Relative => difference / (1.0 + expected.abs()),
            Self::Tolerance { absolute, relative } => {
                difference / (absolute + relative * expected.abs())
            }
            Self::MagnitudeTolerance(tolerance) => {
                difference / (tolerance * expected.abs().max(1.0))
            }
        }
    }
}

/// The worst sample of a comparison.
#[derive(Debug, Clone, Copy)]
struct Worst {
    index: usize,
    actual: f64,
    expected: f64,
}

/// Per-sample differences between a GPU result and its CPU reference.
#[derive(Debug, Clone)]
pub(crate) struct Comparison {
    /// Differences in [`Measure`] units, sorted ascending (a NaN, from a non-finite sample,
    /// sorts last, so it counts as the maximum and as over every threshold).
    sorted: Vec<f32>,
    mean: f64,
    /// Largest `|actual - expected|`, whatever the measure.
    max_absolute: f64,
    measure: Measure,
    worst: Option<Worst>,
    /// Pixel width and channels per pixel, to report the worst sample as `(x, y, channel)`.
    layout: Option<(usize, usize)>,
}

impl Comparison {
    /// Compare `actual` (GPU) against `expected` (CPU) sample by sample.
    pub(crate) fn new<T: Copy + Into<f64>>(actual: &[T], expected: &[T], measure: Measure) -> Self {
        assert_eq!(
            actual.len(),
            expected.len(),
            "compared images must have the same number of samples"
        );
        let mut sorted = Vec::with_capacity(actual.len());
        let mut sum = 0.0_f64;
        let mut max_absolute = 0.0_f64;
        let mut worst: Option<(f64, Worst)> = None;
        for (index, (&actual, &expected)) in actual.iter().zip(expected).enumerate() {
            let (actual, expected) = (actual.into(), expected.into());
            // A positive NaN sorts after every number in the total order.
            let difference = measure.of(actual, expected).abs();
            sorted.push(difference as f32);
            sum += difference;
            max_absolute = max_absolute.max((actual - expected).abs());
            if worst.is_none_or(|(largest, _)| difference.total_cmp(&largest).is_gt()) {
                worst = Some((
                    difference,
                    Worst {
                        index,
                        actual,
                        expected,
                    },
                ));
            }
        }
        sorted.sort_unstable_by(f32::total_cmp);
        let mean = if sorted.is_empty() {
            0.0
        } else {
            sum / sorted.len() as f64
        };
        Self {
            sorted,
            mean,
            max_absolute,
            measure,
            worst: worst.map(|(_, worst)| worst),
            layout: None,
        }
    }

    /// Compare two exports of the same bit depth in sRGB codes.
    pub(crate) fn exports(actual: &ExportImage, expected: &ExportImage) -> Self {
        assert_eq!(
            (actual.width(), actual.height()),
            (expected.width(), expected.height())
        );
        let comparison = match (actual, expected) {
            (ExportImage::Rgb8(a), ExportImage::Rgb8(b)) => {
                Self::new(a.data(), b.data(), Measure::Absolute)
            }
            (ExportImage::Rgb16(a), ExportImage::Rgb16(b)) => {
                Self::new(a.data(), b.data(), Measure::Absolute)
            }
            _ => panic!("bit depth mismatch"),
        };
        comparison.located(actual.width(), 3)
    }

    /// Compare an RGBA8 display readback against a packed RGB8 reference in sRGB codes,
    /// ignoring alpha.
    pub(crate) fn display(actual: &GpuDisplayReadback, expected: &[u8]) -> Self {
        Self::new(&rgb_of_rgba(&actual.rgba), expected, Measure::Absolute)
            .located(actual.width as usize, 3)
    }

    /// Report the worst sample as `(x, y, channel)` of an image `width` pixels wide with
    /// `channels` interleaved samples per pixel.
    pub(crate) fn located(mut self, width: usize, channels: usize) -> Self {
        self.layout = Some((width, channels));
        self
    }

    /// Number of compared samples.
    pub(crate) fn samples(&self) -> usize {
        self.sorted.len()
    }

    /// Largest difference (NaN if a sample was not finite), 0 for an empty comparison.
    pub(crate) fn max(&self) -> f64 {
        self.sorted.last().map_or(0.0, |&d| f64::from(d))
    }

    /// Largest `|actual - expected|`, whatever the measure.
    pub(crate) fn max_absolute(&self) -> f64 {
        self.max_absolute
    }

    /// Mean difference.
    pub(crate) fn mean(&self) -> f64 {
        self.mean
    }

    /// Difference at quantile `q` in `[0, 1]` (nearest rank).
    pub(crate) fn percentile(&self, q: f64) -> f64 {
        if self.sorted.is_empty() {
            return 0.0;
        }
        let rank = (q * self.sorted.len() as f64).ceil() as usize;
        f64::from(self.sorted[rank.clamp(1, self.sorted.len()) - 1])
    }

    /// Number of samples whose difference is over `threshold` (or not a number).
    pub(crate) fn count_over(&self, threshold: f64) -> usize {
        let within = self.sorted.partition_point(|&d| f64::from(d) <= threshold);
        self.sorted.len() - within
    }

    /// Pixel `(x, y)` of the worst sample, given a [`located`](Self::located) comparison.
    pub(crate) fn worst_pixel(&self) -> Option<(usize, usize)> {
        let (width, channels) = self.layout.filter(|&(w, c)| w > 0 && c > 0)?;
        let pixel = self.worst?.index / channels;
        Some((pixel % width, pixel / width))
    }

    /// Panic with the uniform report unless every bound of `tolerance`, an entry of the
    /// [tolerance table](super::tolerances), holds.
    #[track_caller]
    pub(crate) fn assert_within(&self, label: impl fmt::Display, tolerance: &Tolerance) {
        assert_eq!(
            self.measure, tolerance.measure,
            "{label}: {} needs its own measure",
            tolerance.name
        );
        self.assert(format_args!("{label}, {tolerance}"), tolerance.holds(self));
    }

    /// Panic with the uniform report unless `holds`, a condition on these numbers that is not a
    /// parity bound (such as "the stage must visibly act").
    #[track_caller]
    pub(crate) fn assert(&self, label: impl fmt::Display, holds: bool) {
        assert!(holds, "{}", self.report(label));
    }

    /// One line for logs and failures: label, adapter and the statistics.
    pub(crate) fn report(&self, label: impl fmt::Display) -> String {
        format!("{label} on {}: {self}", adapter_name())
    }
}

impl fmt::Display for Comparison {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "{} samples, max {:e}, mean {:e}, p99 {:e}, p99.9 {:e}",
            self.samples(),
            self.max(),
            self.mean(),
            self.percentile(0.99),
            self.percentile(0.999),
        )?;
        if self.measure != Measure::Absolute {
            write!(
                f,
                " ({:?}), max |GPU - CPU| {:e}",
                self.measure, self.max_absolute
            )?;
        }
        if let Some(worst) = self.worst {
            match (self.worst_pixel(), self.layout) {
                (Some((x, y)), Some((_, channels))) => {
                    write!(
                        f,
                        ", worst at ({x}, {y}) channel {}",
                        worst.index % channels
                    )?;
                }
                _ => write!(f, ", worst at sample {}", worst.index)?,
            }
            write!(f, ": GPU {} vs CPU {}", worst.actual, worst.expected)?;
        }
        Ok(())
    }
}

/// The RGB samples of packed RGBA texels.
pub(crate) fn rgb_of_rgba<T: Copy>(rgba: &[T]) -> Vec<T> {
    rgba.as_chunks::<4>()
        .0
        .iter()
        .flat_map(|pixel| pixel[..3].iter().copied())
        .collect()
}

/// The adapter the tests run on, for failure reports.
fn adapter_name() -> &'static str {
    static NAME: OnceLock<String> = OnceLock::new();
    NAME.get_or_init(|| match crate::request_hardware_adapter() {
        Ok(adapter) => {
            let info = adapter.get_info();
            format!("{} ({:?}, {:?})", info.name, info.backend, info.device_type)
        }
        Err(_) => "no adapter".to_owned(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::tolerances;

    #[test]
    fn statistics_of_an_asymmetric_f32_plane() {
        // 2x2 RGB image: one large difference at pixel (1, 1), channel 2.
        let expected = [
            0.0_f32, 1.0, 2.0, 3.0, 4.0, 5.0, 6.0, 7.0, 8.0, 9.0, 10.0, 11.0,
        ];
        let mut actual = expected;
        actual[1] += 0.5;
        actual[11] -= 3.0;
        let comparison = Comparison::new(&actual, &expected, Measure::Absolute).located(2, 3);
        assert_eq!(comparison.samples(), 12);
        assert_eq!(comparison.max(), 3.0);
        assert!((comparison.mean() - 3.5 / 12.0).abs() < 1e-12);
        assert_eq!(comparison.count_over(0.25), 2);
        assert_eq!(comparison.count_over(3.0), 0);
        assert_eq!(comparison.percentile(0.5), 0.0);
        assert_eq!(comparison.percentile(0.9), 0.5);
        assert_eq!(comparison.percentile(1.0), 3.0);
        assert_eq!(comparison.worst_pixel(), Some((1, 1)));
        let report = comparison.to_string();
        assert!(
            report.contains("worst at (1, 1) channel 2: GPU 8 vs CPU 11"),
            "{report}"
        );
    }

    #[test]
    fn tolerance_and_relative_measures() {
        let tolerance = Measure::Tolerance {
            absolute: 1.0,
            relative: 0.5,
        };
        // |3 - 1| / (1 + 0.5 * 1) and |3 - 1| / (1 + 1).
        assert!((tolerance.of(3.0, 1.0) - 2.0 / 1.5).abs() < 1e-12);
        assert!((Measure::Relative.of(3.0, 1.0) - 1.0).abs() < 1e-12);
        let magnitude = Measure::MagnitudeTolerance(0.5);
        assert!((magnitude.of(0.5, 0.25) - 0.5).abs() < 1e-12);
        assert!((magnitude.of(5.0, 4.0) - 0.5).abs() < 1e-12);
    }

    #[test]
    fn a_non_finite_sample_is_the_worst_and_over_every_threshold() {
        let comparison = Comparison::new(&[f32::NAN, 1.0], &[0.0, 1.0], tolerances::F32_PARITY);
        assert!(comparison.max().is_nan());
        assert_eq!(comparison.count_over(f64::MAX), 1);
        assert!(comparison.to_string().contains("worst at sample 0"));
    }

    #[test]
    fn integer_images_and_alpha_are_compared_in_codes() {
        let readback = GpuDisplayReadback {
            width: 2,
            height: 1,
            rgba: vec![10, 20, 30, 255, 40, 50, 60, 0],
        };
        let comparison = Comparison::display(&readback, &[10, 22, 30, 40, 50, 59]);
        assert_eq!(comparison.max(), 2.0);
        assert_eq!(comparison.count_over(1.0), 1);
        let wide = Comparison::new(&[0_u16, 65535], &[1, 65000], Measure::Absolute);
        assert_eq!(wide.max(), 535.0);
    }
}
