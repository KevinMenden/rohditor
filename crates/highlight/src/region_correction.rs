//! Robust channel ratios measured on the clean border ring of each
//! clipped region, plus an image-wide pool for regions without enough
//! border evidence.
//!
//! The Opposed model is `estimate = reference(target) * ratio`. A
//! border cell supplies one ratio sample per `(channel, support set)`
//! pair (see [`crate::support`]); the support set must match the target's
//! because the reference differs by set. Samples are reduced with a trimmed
//! mean using fixed-size accumulators per region, so memory stays bounded
//! by the region count however large a region's ring is.
//!
//! Determinism: the ring is scanned sequentially in raster order, so the
//! floating-point accumulation order never depends on the thread count.

use crate::cells::{CellSummaries, allocation_error};
use crate::interior_evidence;
use crate::regions::Regions;
use crate::support::{self, ChannelMask};
use crate::trimmed_mean::{Pass, Slot};
use crate::{CancellationCheck, ChannelDetectionLevels, HighlightError, checkpoint};

/// Non-empty subsets of the two opposing channels, per target channel.
pub(crate) const PATTERNS_PER_CHANNEL: usize = 3;
/// Accumulators per region: 3 target channels x 3 support sets.
pub(crate) const SLOTS_PER_REGION: usize = 3 * PATTERNS_PER_CHANNEL;
/// A border cell only describes the clipped object if its own value in the
/// corrected channel is near the clip level: right outside a continuous
/// shoulder the channel has only just dropped below clipping. A much darker
/// ring cell sits across a sharp edge in the background, where the
/// color says nothing about the blown interior.
pub(crate) const BORDER_MIN_FRACTION: f32 = 0.5;
pub(crate) const CHECKPOINT_ROWS: usize = 64;

/// A region's ratio for one target: from its interior evidence, its border
/// ring or the image-wide pool.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct RegionRatio {
    /// Trimmed-mean ratio of the target channel to its opposing reference.
    pub ratio: f32,
    /// Mean `log2` ratio of the two support channels over the same
    /// samples; `None` unless the support set has two channels.
    pub support_log_ratio: Option<f32>,
}

/// Which `(channel, support set)` slots are ever looked up: a region only
/// needs the slots its own clipped sites use, and the pool only those used
/// anywhere. Border samples for all other slots would be wasted work.
struct WantedSlots {
    /// Per region label, bit `offset` = slot `offset` is looked up.
    per_region: Vec<u16>,
    /// Union over all regions.
    any: u16,
}

impl WantedSlots {
    fn scan(
        summaries: &CellSummaries,
        regions: &Regions,
        levels: ChannelDetectionLevels,
        cancellation: &dyn CancellationCheck,
    ) -> Result<Self, HighlightError> {
        let entries = regions.count() as usize + 1;
        let mut per_region = Vec::new();
        per_region
            .try_reserve_exact(entries)
            .map_err(|_| allocation_error(entries))?;
        per_region.resize(entries, 0_u16);
        let mut any = 0_u16;
        for y in 0..summaries.height {
            if y % CHECKPOINT_ROWS == 0 {
                checkpoint(cancellation)?;
            }
            for (x, &label) in regions.row(y).iter().enumerate() {
                let clipped = summaries.clipped_channels_at(x, y);
                if label == 0 || clipped == 0 {
                    continue;
                }
                // Fully blown cells (no clean opposing channel by flags) have
                // no support: skip them without loading their means.
                let has_clean_channel = |channel: usize| {
                    (0..3)
                        .any(|other| other != channel && summaries.is_usable_and_clean(x, y, other))
                };
                let candidates =
                    |channel: usize| clipped & (1 << channel) != 0 && has_clean_channel(channel);
                if !(0..3).any(candidates) {
                    continue;
                }
                let cell = summaries.get(x, y);
                for channel in (0..3).filter(|&c| candidates(c)) {
                    let support = support::support_mask(cell, channel, levels);
                    if let Some(pattern) = pattern_position(channel, support) {
                        let bit = 1_u16 << (channel * PATTERNS_PER_CHANNEL + pattern);
                        per_region[label as usize] |= bit;
                        any |= bit;
                    }
                }
            }
        }
        Ok(Self { per_region, any })
    }

    fn region_wants(&self, label: u32, offset: usize) -> bool {
        self.per_region[label as usize] & (1 << offset) != 0
    }

    fn pool_wants(&self, offset: usize) -> bool {
        self.any & (1 << offset) != 0
    }
}

/// Border corrections for every region plus the global pool (group 0).
#[derive(Debug)]
pub(crate) struct RegionCorrections {
    /// Evidence from the clean border rings.
    slots: Vec<Slot>,
    /// Better evidence for single-channel support, from inside the regions;
    /// `None` when no site needs it (see [`crate::interior_evidence`]).
    interior: Option<Vec<Slot>>,
}

impl RegionCorrections {
    pub(crate) fn build(
        summaries: &CellSummaries,
        regions: &Regions,
        levels: ChannelDetectionLevels,
        cancellation: &dyn CancellationCheck,
    ) -> Result<Self, HighlightError> {
        let slot_count = (regions.count() as usize + 1)
            .checked_mul(SLOTS_PER_REGION)
            .ok_or_else(|| allocation_error(usize::MAX))?;
        let mut slots = empty_slots(slot_count)?;
        let wanted = WantedSlots::scan(summaries, regions, levels, cancellation)?;

        for pass in [Pass::Moments, Pass::Trim] {
            for y in 0..summaries.height {
                if y % CHECKPOINT_ROWS == 0 {
                    checkpoint(cancellation)?;
                }
                for (x, &label) in regions.row(y).iter().enumerate() {
                    // Border ring = inside a region's dilation, outside its mask.
                    if label == 0 || summaries.clipped_channels_at(x, y) != 0 {
                        continue;
                    }
                    let cell = summaries.get(x, y);
                    let region_base = label as usize * SLOTS_PER_REGION;
                    for channel in
                        (0..3).filter(|c| regions.clipped_channels(label) & (1 << c) != 0)
                    {
                        if cell.means[channel] < BORDER_MIN_FRACTION * levels.for_channel(channel) {
                            continue;
                        }
                        for (pattern, support) in support_patterns(channel).into_iter().enumerate()
                        {
                            let offset = channel * PATTERNS_PER_CHANNEL + pattern;
                            let for_region = wanted.region_wants(label, offset);
                            let for_pool = wanted.pool_wants(offset);
                            if !for_region && !for_pool {
                                continue;
                            }
                            let Some(value) = support::target_ratio(cell, channel, support, levels)
                            else {
                                continue;
                            };
                            let log_ratio = support::support_log_ratio(cell, support);
                            if for_region {
                                slots[region_base + offset].add(pass, value, log_ratio);
                            }
                            if for_pool {
                                slots[offset].add(pass, value, log_ratio);
                            }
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
        let mut corrections = Self {
            slots,
            interior: None,
        };
        if (0..SLOTS_PER_REGION).any(|offset| !is_two_channel(offset) && wanted.pool_wants(offset))
        {
            let interior = interior_evidence::measure(
                summaries,
                regions,
                levels,
                &corrections,
                empty_slots(slot_count)?,
                cancellation,
            )?;
            corrections.interior = Some(interior);
        }
        Ok(corrections)
    }

    /// Ratio for a target of `channel` with opposing `support` inside
    /// region `label`: the region's own evidence, else the global pool, else
    /// `None`. For single-channel support, evidence from inside regions comes
    /// before evidence from their borders.
    pub(crate) fn lookup(
        &self,
        label: u32,
        channel: usize,
        support: ChannelMask,
    ) -> Option<RegionRatio> {
        let offset = channel * PATTERNS_PER_CHANNEL + pattern_position(channel, support)?;
        self.lookup_slot(label, offset)
    }

    /// [`Self::lookup`] by slot index `channel * 3 + pattern`, where
    /// `pattern` follows [`support_patterns`].
    pub(crate) fn lookup_slot(&self, label: u32, offset: usize) -> Option<RegionRatio> {
        let has_ratio = is_two_channel(offset);
        [label as usize, 0].into_iter().find_map(|group| {
            let index = group * SLOTS_PER_REGION + offset;
            self.interior
                .as_ref()
                .and_then(|interior| interior[index].value(has_ratio))
                .or_else(|| self.slots[index].value(has_ratio))
        })
    }
}

fn empty_slots(count: usize) -> Result<Vec<Slot>, HighlightError> {
    let mut slots = Vec::new();
    slots
        .try_reserve_exact(count)
        .map_err(|_| allocation_error(count))?;
    slots.resize(count, Slot::default());
    Ok(slots)
}

/// True for the slots whose support set has two channels: the last pattern of
/// each target channel, the only one that carries a support ratio.
fn is_two_channel(offset: usize) -> bool {
    offset % PATTERNS_PER_CHANNEL == PATTERNS_PER_CHANNEL - 1
}

/// Logical bytes of the accumulators (border and interior) for the worst-case
/// region count.
pub(crate) fn scratch_bytes(cell_width: usize, cell_height: usize) -> Option<usize> {
    let per_region = (2 * SLOTS_PER_REGION)
        .checked_mul(std::mem::size_of::<Slot>())?
        .checked_add(std::mem::size_of::<u16>())?;
    crate::regions::max_regions(cell_width, cell_height)?.checked_mul(per_region)
}

/// The three non-empty subsets of the channels opposing `channel`, in a
/// fixed order matching [`pattern_position`].
fn support_patterns(channel: usize) -> [ChannelMask; PATTERNS_PER_CHANNEL] {
    let mut others = (0..3).filter(|&other| other != channel);
    let (first, second) = (others.next().unwrap_or(0), others.next().unwrap_or(0));
    [1 << first, 1 << second, (1 << first) | (1 << second)]
}

pub(crate) fn pattern_position(channel: usize, support: ChannelMask) -> Option<usize> {
    support_patterns(channel)
        .iter()
        .position(|&pattern| pattern == support)
}
