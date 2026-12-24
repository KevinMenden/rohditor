//! Robust mean of one `(region, channel, support set)` group, computed in two
//! scans with constant memory: samples far from the mean are left out.

use crate::region_correction::BorderCorrection;

/// A region (or the global pool) needs this many border samples to be used.
const MIN_BORDER_CELLS: u32 = 3;
/// Samples further than this many standard deviations from the mean are
/// dropped from the trimmed mean (edge pollution from a differently colored
/// neighbour, noise outliers).
const TRIM_DEVIATIONS: f64 = 2.0;
/// Absolute floor on the trimming tolerance so identical samples all survive
/// f32 rounding.
const TRIM_FLOOR: f32 = 1e-5;

/// The two scans over the samples: moments first, then the trimmed sums.
#[derive(Clone, Copy)]
pub(crate) enum Pass {
    Moments,
    Trim,
}

/// Fixed-size accumulator for one `(region, channel, support set)` trimmed
/// mean. `accum` is reused by each pass (sum, then sum of the kept samples)
/// and so is `second_accum` (sum of squares, then the sum of the kept
/// samples' support-channel log ratios).
#[derive(Debug, Clone, Copy, Default)]
pub(crate) struct Slot {
    count: u32,
    kept: u32,
    accum: f64,
    /// Pass 1: sum of squares. Pass 2: sum of the kept samples' log ratios
    /// of the two support channels (two-channel support only), so the target
    /// can check that the border is the same color.
    second_accum: f64,
    mean: f32,
    tolerance: f32,
}

impl Slot {
    pub(crate) fn add(&mut self, pass: Pass, value: f32, log_ratio: Option<f32>) {
        let wide = f64::from(value);
        match pass {
            Pass::Moments => {
                self.count += 1;
                self.accum += wide;
                self.second_accum += wide * wide;
            }
            Pass::Trim => {
                if (value - self.mean).abs() <= self.tolerance {
                    self.kept += 1;
                    self.accum += wide;
                    self.second_accum += f64::from(log_ratio.unwrap_or(0.0));
                }
            }
        }
    }

    /// Turn the pass-1 moments into the trimming window and clear the
    /// accumulators for pass 2.
    pub(crate) fn finish_moments(&mut self) {
        if self.count != 0 {
            let count = f64::from(self.count);
            let mean = self.accum / count;
            let variance = (self.second_accum / count - mean * mean).max(0.0);
            self.mean = mean as f32;
            self.tolerance = (TRIM_DEVIATIONS * variance.sqrt()) as f32 + TRIM_FLOOR;
        }
        self.accum = 0.0;
        self.second_accum = 0.0;
    }

    /// The trimmed mean (and mean support ratio), if there were enough
    /// samples.
    pub(crate) fn value(&self, has_ratio: bool) -> Option<BorderCorrection> {
        if self.count < MIN_BORDER_CELLS || self.kept == 0 {
            return None;
        }
        let kept = f64::from(self.kept);
        Some(BorderCorrection {
            ratio: (self.accum / kept) as f32,
            support_log_ratio: has_ratio.then(|| (self.second_accum / kept) as f32),
        })
    }
}
