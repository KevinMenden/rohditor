//! Channel ratios for sites that only one opposing channel can support,
//! measured inside the clipped regions.
//!
//! Where two channels are clipped, both are rebuilt from the one that is left.
//! The clean border is poor evidence there: it is darker, often another
//! object (branches in front of a bright sky), and each channel would use
//! different border cells, so their colors would not fit together. The band
//! between the border and such a site is better: only one channel is clipped
//! there, and its estimate from the two others is reliable. Every cell of that
//! band gives the ratios of both clipped channels at once.

use crate::cells::{CellSummaries, CellSummary};
use crate::region_correction::{
    BORDER_MIN_FRACTION, CHECKPOINT_ROWS, PATTERNS_PER_CHANNEL, RegionCorrections,
    SLOTS_PER_REGION, pattern_position,
};
use crate::regions::Regions;
use crate::support;
use crate::trimmed_mean::{Pass, Slot};
use crate::{CancellationCheck, ChannelDetectionLevels, HighlightError, checkpoint};

/// Fill `slots` (group 0 is the image-wide pool, then one group per region)
/// from the cells with exactly one clipped channel. `borders` supplies the
/// estimate of that channel.
pub(crate) fn measure(
    summaries: &CellSummaries,
    regions: &Regions,
    levels: ChannelDetectionLevels,
    borders: &RegionCorrections,
    mut slots: Vec<Slot>,
    cancellation: &dyn CancellationCheck,
) -> Result<Vec<Slot>, HighlightError> {
    for pass in [Pass::Moments, Pass::Trim] {
        for y in 0..summaries.height {
            if y % CHECKPOINT_ROWS == 0 {
                checkpoint(cancellation)?;
            }
            for (x, &label) in regions.row(y).iter().enumerate() {
                let clipped = summaries.clipped_channels_at(x, y);
                if clipped.count_ones() != 1 {
                    continue;
                }
                let clipped = clipped.trailing_zeros() as usize;
                let cell = summaries.get(x, y);
                let Some(colors) = completed_colors(cell, clipped, label, levels, borders) else {
                    continue;
                };
                for support in (0..3).filter(|&channel| channel != clipped) {
                    let other = 3 - clipped - support;
                    // Stay near the sites that need this evidence: there,
                    // `other` is clipped too.
                    if colors[other] < BORDER_MIN_FRACTION * levels.for_channel(other) {
                        continue;
                    }
                    for target in [clipped, other] {
                        let Some(pattern) = pattern_position(target, 1 << support) else {
                            continue;
                        };
                        let offset = target * PATTERNS_PER_CHANNEL + pattern;
                        let ratio = colors[target] / colors[support];
                        slots[label as usize * SLOTS_PER_REGION + offset].add(pass, ratio, None);
                        slots[offset].add(pass, ratio, None);
                    }
                }
            }
        }
        if matches!(pass, Pass::Moments) {
            for slot in &mut slots {
                slot.finish_moments();
            }
        }
    }
    checkpoint(cancellation)?;
    Ok(slots)
}

/// The color of a cell whose only `clipped` channel is estimated from the two
/// others, or `None` when they are too dark or the border has another color.
fn completed_colors(
    cell: CellSummary,
    clipped: usize,
    label: u32,
    levels: ChannelDetectionLevels,
    borders: &RegionCorrections,
) -> Option<[f32; 3]> {
    let support = support::support_mask(cell, clipped, levels);
    if support.count_ones() != 2 {
        return None;
    }
    let border = borders.lookup(label, clipped, support)?;
    let support_ratio = support::support_log_ratio(cell, support);
    if !support::chromaticity_agrees(support, support_ratio, border.support_log_ratio) {
        return None;
    }
    let mut colors = cell.means;
    colors[clipped] =
        (support::reference(cell, support)? * border.ratio).max(levels.for_channel(clipped));
    Some(colors)
}
