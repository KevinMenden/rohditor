//! Wall-clock timings of the CPU pipeline stages.

use std::ops::AddAssign;
use std::time::Duration;

/// Wall-clock timings for each full-frame CPU stage.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct StageTimings {
    pub metadata: Duration,
    pub normalization: Duration,
    pub highlight_processing: Duration,
    /// Compatibility alias for diagnostics consumers from the Clip-only
    /// pipeline. New code should use [`Self::highlight_processing`].
    pub highlight_clipping: Duration,
    pub demosaic: Duration,
    pub false_color: Duration,
    pub chroma_noise_reduction: Duration,
    pub luminance_noise_reduction: Duration,
    pub capture_sharpening: Duration,
    /// Developing the copies of the image that mask layers blend in, all their stages together.
    pub local_detail: Duration,
    pub optics: Duration,
    pub defringe: Duration,
    pub resampling: Duration,
    pub color_conversion: Duration,
    /// The spot heal and clone spots, on the base after color conversion.
    pub retouch: Duration,
    pub adjustments: Duration,
    pub output_conversion: Duration,
    pub total: Duration,
}

impl StageTimings {
    /// Take over the timings of a reconstruction (the preparation stages), keeping the
    /// stages `self` ran itself.
    ///
    /// The preparation stages are `metadata` through `resampling`: metadata, normalization,
    /// highlight processing, demosaic, the capture stages (false color, noise reduction,
    /// sharpening), optics, defringe and resampling. `self` does not run those, so they
    /// are overwritten, except `metadata`, which `self` also spends time on (resolving
    /// the camera color), and `total`; both are added. The render stages `local_detail`,
    /// `color_conversion`, `retouch`, `adjustments` and `output_conversion` are left alone.
    pub fn absorb_preparation(&mut self, preparation: &Self) {
        // Destructure without `..` so that adding a field to `StageTimings` is a compile
        // error here, where it has to be classified as a preparation or a render stage.
        let Self {
            metadata,
            normalization,
            highlight_processing,
            highlight_clipping,
            demosaic,
            false_color,
            chroma_noise_reduction,
            luminance_noise_reduction,
            capture_sharpening,
            local_detail: _,
            optics,
            defringe,
            resampling,
            color_conversion: _,
            retouch: _,
            adjustments: _,
            output_conversion: _,
            total,
        } = *preparation;
        self.metadata += metadata;
        self.normalization = normalization;
        self.highlight_processing = highlight_processing;
        self.highlight_clipping = highlight_clipping;
        self.demosaic = demosaic;
        self.false_color = false_color;
        self.chroma_noise_reduction = chroma_noise_reduction;
        self.luminance_noise_reduction = luminance_noise_reduction;
        self.capture_sharpening = capture_sharpening;
        self.optics = optics;
        self.defringe = defringe;
        self.resampling = resampling;
        self.total += total;
    }
}

/// Field-wise sum, for adding the timings of consecutive steps of one request.
impl AddAssign for StageTimings {
    fn add_assign(&mut self, other: Self) {
        let Self {
            metadata,
            normalization,
            highlight_processing,
            highlight_clipping,
            demosaic,
            false_color,
            chroma_noise_reduction,
            luminance_noise_reduction,
            capture_sharpening,
            local_detail,
            optics,
            defringe,
            resampling,
            color_conversion,
            retouch,
            adjustments,
            output_conversion,
            total,
        } = other;
        self.metadata += metadata;
        self.normalization += normalization;
        self.highlight_processing += highlight_processing;
        self.highlight_clipping += highlight_clipping;
        self.demosaic += demosaic;
        self.false_color += false_color;
        self.chroma_noise_reduction += chroma_noise_reduction;
        self.luminance_noise_reduction += luminance_noise_reduction;
        self.capture_sharpening += capture_sharpening;
        self.local_detail += local_detail;
        self.optics += optics;
        self.defringe += defringe;
        self.resampling += resampling;
        self.color_conversion += color_conversion;
        self.retouch += retouch;
        self.adjustments += adjustments;
        self.output_conversion += output_conversion;
        self.total += total;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Every field set to a distinct value, `base + 1` microseconds up to `base + 18`.
    fn distinct(base: u64) -> StageTimings {
        let us = |n: u64| Duration::from_micros(base + n);
        StageTimings {
            metadata: us(1),
            normalization: us(2),
            highlight_processing: us(3),
            highlight_clipping: us(4),
            demosaic: us(5),
            false_color: us(6),
            chroma_noise_reduction: us(7),
            luminance_noise_reduction: us(8),
            capture_sharpening: us(9),
            local_detail: us(10),
            optics: us(11),
            defringe: us(12),
            resampling: us(13),
            color_conversion: us(14),
            adjustments: us(15),
            output_conversion: us(16),
            total: us(17),
            retouch: us(18),
        }
    }

    #[test]
    fn add_assign_sums_every_field() {
        let mut sum = distinct(0);
        sum += distinct(100);
        // Field n holds `n + (100 + n)` after the sum; a field that is not added would
        // keep `n`, and a field that is overwritten would hold `100 + n`.
        let expected = |n: u64| Duration::from_micros(2 * n + 100);
        assert_eq!(sum.metadata, expected(1));
        assert_eq!(sum.normalization, expected(2));
        assert_eq!(sum.highlight_processing, expected(3));
        assert_eq!(sum.highlight_clipping, expected(4));
        assert_eq!(sum.demosaic, expected(5));
        assert_eq!(sum.false_color, expected(6));
        assert_eq!(sum.chroma_noise_reduction, expected(7));
        assert_eq!(sum.luminance_noise_reduction, expected(8));
        assert_eq!(sum.capture_sharpening, expected(9));
        assert_eq!(sum.local_detail, expected(10));
        assert_eq!(sum.optics, expected(11));
        assert_eq!(sum.defringe, expected(12));
        assert_eq!(sum.resampling, expected(13));
        assert_eq!(sum.color_conversion, expected(14));
        assert_eq!(sum.adjustments, expected(15));
        assert_eq!(sum.output_conversion, expected(16));
        assert_eq!(sum.total, expected(17));
        assert_eq!(sum.retouch, expected(18));
    }

    #[test]
    fn absorb_preparation_takes_the_preparation_stages_and_keeps_the_render_stages() {
        let mut target = distinct(0);
        let preparation = distinct(100);
        target.absorb_preparation(&preparation);
        let own = |n: u64| Duration::from_micros(n);
        let taken = |n: u64| Duration::from_micros(100 + n);
        // Metadata and total accumulate.
        assert_eq!(target.metadata, own(1) + taken(1));
        assert_eq!(target.total, own(17) + taken(17));
        // The other preparation stages are overwritten.
        assert_eq!(target.normalization, taken(2));
        assert_eq!(target.highlight_processing, taken(3));
        assert_eq!(target.highlight_clipping, taken(4));
        assert_eq!(target.demosaic, taken(5));
        assert_eq!(target.false_color, taken(6));
        assert_eq!(target.chroma_noise_reduction, taken(7));
        assert_eq!(target.luminance_noise_reduction, taken(8));
        assert_eq!(target.capture_sharpening, taken(9));
        assert_eq!(target.optics, taken(11));
        assert_eq!(target.defringe, taken(12));
        assert_eq!(target.resampling, taken(13));
        // The render stages stay as the target had them.
        assert_eq!(target.local_detail, own(10));
        assert_eq!(target.color_conversion, own(14));
        assert_eq!(target.retouch, own(18));
        assert_eq!(target.adjustments, own(15));
        assert_eq!(target.output_conversion, own(16));
    }
}
