//! Checks on the decoded sensor data: layout, levels and where the sensor
//! really saturates.

use rohditor_core::{LinearNormalization, NormalizationContract, RawCropPolicy, SensorLayout};
use rohditor_raw::RawFrame;

use super::report::Check;
use crate::cli::inspect::format_rect;

/// Width of the window at the top of a channel's histogram, as a share of the
/// black-to-white range. Sony bodies saturate over a shoulder about 3% wide.
const PLATEAU_WINDOW: f32 = 0.02;
/// A channel counts as clipped when its top window holds at least this many
/// photosites and this many times as many as the window just below it. A
/// natural highlight tail thins out toward its maximum; clipping piles up.
const MIN_PLATEAU_SITES: u64 = 50;
const MIN_PLATEAU_RATIO: f64 = 3.0;
/// Values this far above the metadata white mean the white level is wrong for
/// the data (Sony bodies reach 1.09).
const MAX_PEAK: f32 = 1.25;
/// Clip and Opposed detect clipping at the metadata white level (1.0). A
/// sensor that saturates below this leaves clipped highlights undetected,
/// which shows as colored casts in blown areas.
const MIN_SATURATION: f32 = 0.99;

/// Dimensions, active area, crop and CFA phase (or linear RGB), validated
/// exactly as the pipeline will validate them.
pub(super) fn layout(frame: &RawFrame) -> (Check, Option<SensorLayout>) {
    let info = &frame.info;
    let size = format!(
        "{}x{}, active area {}",
        info.width,
        info.height,
        format_rect(info.active_area)
    );
    if LinearNormalization::describes(info) {
        return match LinearNormalization::from_frame(frame, RawCropPolicy::Recommended) {
            Ok(linear) => {
                let crop = linear.crop();
                let check = Check::pass(
                    "layout",
                    format!(
                        "{size}, crop {}x{} at {},{}, linear RGB (no mosaic)",
                        crop.width, crop.height, crop.x, crop.y
                    ),
                );
                (check, Some(SensorLayout::Linear(linear)))
            }
            Err(error) => (Check::fail("layout", error.to_string()), None),
        };
    }
    match NormalizationContract::from_frame(frame, RawCropPolicy::Recommended) {
        Ok(contract) => {
            let crop = contract.crop();
            let (crop_x, crop_y) = crop.origin();
            let (crop_width, crop_height) = crop.dimensions();
            let check = Check::pass(
                "layout",
                format!(
                    "{size}, crop {crop_width}x{crop_height} at {crop_x},{crop_y}, CFA {} at the \
                     crop origin",
                    crop.pattern().name(),
                ),
            );
            (check, Some(SensorLayout::Mosaic(contract)))
        }
        Err(error) => (Check::fail("layout", error.to_string()), None),
    }
}

/// Black and white levels against the data: a peak far above white means the
/// white level does not match the data's scale.
pub(super) fn levels(black: &[f32], white: &[f32], peaks: Option<[ChannelPeak; 3]>) -> Check {
    let summary = format!("black {black:?}, white {white:?}");
    let highest = peaks.map_or(0.0, |peaks| {
        peaks.iter().map(|peak| peak.peak).fold(0.0, f32::max)
    });
    if highest > MAX_PEAK {
        return Check::fail(
            "levels",
            format!("{summary}; data reaches {highest:.2}x white, so the white level is wrong"),
        );
    }
    Check::pass("levels", summary)
}

/// Where each channel's values pile up, relative to the metadata white.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(super) struct ChannelPeak {
    /// The brightest value, normalized so black is 0 and white is 1.
    pub(super) peak: f32,
    /// Photosites within [`PLATEAU_WINDOW`] of the peak.
    pub(super) top_sites: u64,
    /// Photosites in the window of the same width just below that.
    pub(super) below_sites: u64,
}

impl ChannelPeak {
    pub(super) fn is_clipped(self) -> bool {
        self.top_sites >= MIN_PLATEAU_SITES
            && self.top_sites as f64 >= MIN_PLATEAU_RATIO * self.below_sites as f64
    }
}

/// Measure the red, green and blue peaks inside the crop.
pub(super) fn channel_peaks(frame: &RawFrame, layout: &SensorLayout) -> [ChannelPeak; 3] {
    let mut histograms = [(); 3].map(|()| vec![0_u64; usize::from(u16::MAX) + 1]);
    let levels = match layout {
        SensorLayout::Mosaic(contract) => mosaic_histograms(frame, contract, &mut histograms),
        SensorLayout::Linear(linear) => linear_histograms(frame, linear, &mut histograms),
    };
    [0, 1, 2].map(|channel| {
        let (black, white) = levels[channel];
        channel_peak(&histograms[channel], black, white)
    })
}

/// Fill one histogram per CFA color; returns each color's black and white.
fn mosaic_histograms(
    frame: &RawFrame,
    contract: &NormalizationContract,
    histograms: &mut [Vec<u64>; 3],
) -> [(f32, f32); 3] {
    let crop = contract.crop();
    let (origin_x, origin_y) = crop.origin();
    let (width, height) = crop.dimensions();
    let pattern = crop.pattern();
    for y in 0..height {
        let row = &frame.mosaic[(origin_y + y) * frame.row_stride + origin_x..][..width];
        for (x, &value) in row.iter().enumerate() {
            histograms[pattern.color_at(x, y).channel_index()][usize::from(value)] += 1;
        }
    }
    // The levels of the first site of each color within the crop. Per-site
    // black patterns differ by a few codes at most, far below the window.
    let mut levels = [(0.0_f32, 1.0_f32); 3];
    for (y, x) in [(0, 0), (0, 1), (1, 0), (1, 1)] {
        if let Ok(pair) = contract.levels_at_sensor(origin_x + x, origin_y + y) {
            levels[pattern.color_at(x, y).channel_index()] = pair;
        }
    }
    levels
}

/// Fill one histogram per RGB component; returns each component's black and
/// white.
fn linear_histograms(
    frame: &RawFrame,
    linear: &LinearNormalization,
    histograms: &mut [Vec<u64>; 3],
) -> [(f32, f32); 3] {
    let crop = linear.crop();
    for y in 0..crop.height {
        let start = (crop.y + y) * frame.row_stride + crop.x * 3;
        for (index, &value) in frame.mosaic[start..][..crop.width * 3].iter().enumerate() {
            histograms[index % 3][usize::from(value)] += 1;
        }
    }
    let (black, white) = linear.levels();
    [0, 1, 2].map(|channel| (black[channel], white[channel]))
}

/// The peak of one channel's value histogram.
fn channel_peak(histogram: &[u64], black: f32, white: f32) -> ChannelPeak {
    let Some(maximum) = histogram.iter().rposition(|count| *count > 0) else {
        return ChannelPeak {
            peak: 0.0,
            top_sites: 0,
            below_sites: 0,
        };
    };
    let window = (PLATEAU_WINDOW * (white - black)).ceil().max(1.0) as usize;
    let top_start = maximum.saturating_sub(window - 1);
    let below_start = top_start.saturating_sub(window);
    ChannelPeak {
        peak: (maximum as f32 - black) / (white - black),
        top_sites: histogram[top_start..=maximum].iter().sum(),
        below_sites: histogram[below_start..top_start].iter().sum(),
    }
}

/// Fail when a channel visibly clips below the level that highlight handling
/// treats as clipped.
pub(super) fn saturation(peaks: [ChannelPeak; 3]) -> Check {
    let names = ["red", "green", "blue"];
    let summary = names
        .iter()
        .zip(peaks)
        .map(|(name, peak)| {
            format!(
                "{name} {:.3}{}",
                peak.peak,
                if peak.is_clipped() { " (clipped)" } else { "" }
            )
        })
        .collect::<Vec<_>>()
        .join(", ");
    let low: Vec<&str> = names
        .iter()
        .zip(peaks)
        .filter(|(_, peak)| peak.is_clipped() && peak.peak < MIN_SATURATION)
        .map(|(name, _)| *name)
        .collect();
    if !low.is_empty() {
        return Check::fail(
            "saturation",
            format!(
                "{summary}: {} saturate below the metadata white, so clipped highlights there go \
                 undetected; the white level needs a per-format correction",
                low.join(" and ")
            ),
        );
    }
    if peaks.iter().any(|peak| peak.is_clipped()) {
        Check::pass("saturation", format!("peaks relative to white: {summary}"))
    } else {
        Check::pass(
            "saturation",
            format!("peaks relative to white: {summary}; no clipped area to measure"),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cli::qualify::report::Status;

    fn histogram(entries: &[(usize, u64)]) -> Vec<u64> {
        let mut histogram = vec![0; 1024];
        for &(value, count) in entries {
            histogram[value] = count;
        }
        histogram
    }

    fn peak(peak: f32, top_sites: u64, below_sites: u64) -> ChannelPeak {
        ChannelPeak {
            peak,
            top_sites,
            below_sites,
        }
    }

    #[test]
    fn sites_piling_up_at_the_peak_count_as_clipped() {
        // Black 0, white 1000: the windows are 20 codes wide.
        let measured = channel_peak(
            &histogram(&[(100, 9_000), (970, 30), (985, 40), (1000, 200)]),
            0.0,
            1000.0,
        );

        assert!((measured.peak - 1.0).abs() < 1.0e-6);
        assert_eq!((measured.top_sites, measured.below_sites), (240, 30));
        assert!(measured.is_clipped());
    }

    #[test]
    fn a_thinning_highlight_tail_is_not_clipped() {
        let measured = channel_peak(
            &histogram(&[(100, 9_000), (880, 400), (895, 60), (900, 10)]),
            100.0,
            1000.0,
        );

        assert!((measured.peak - 800.0 / 900.0).abs() < 1.0e-6);
        assert_eq!((measured.top_sites, measured.below_sites), (70, 400));
        assert!(!measured.is_clipped());
        // Too few sites for a plateau, however they are spread.
        assert!(!peak(1.0, 49, 0).is_clipped());
    }

    #[test]
    fn clipping_below_white_fails_and_above_white_passes() {
        let clipped = |value| peak(value, 1_000, 10);
        let unclipped = peak(0.4, 3, 10);

        let low = saturation([clipped(0.95), clipped(1.0), unclipped]);
        assert_eq!(low.status, Status::Fail);
        assert!(low.detail.contains("red saturate"), "{}", low.detail);

        // Sony bodies saturate a few percent above the metadata white.
        let high = saturation([clipped(1.06), clipped(1.07), clipped(1.06)]);
        assert_eq!(high.status, Status::Pass);

        let none = saturation([unclipped; 3]);
        assert_eq!(none.status, Status::Pass);
        assert!(none.detail.contains("no clipped area"));
    }

    #[test]
    fn data_far_above_white_fails_the_levels() {
        let (black, white) = ([256.0; 4], [4095.0]);

        assert_eq!(
            levels(&black, &white, Some([peak(1.09, 0, 0); 3])).status,
            Status::Pass
        );
        // 14-bit data against a 12-bit white level.
        assert_eq!(
            levels(&black, &white, Some([peak(4.0, 0, 0); 3])).status,
            Status::Fail
        );
    }
}
