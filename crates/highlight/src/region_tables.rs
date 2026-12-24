//! Opposed's region step on cell evidence computed elsewhere.
//!
//! A GPU executor can build the per-cell summaries and run the per-site
//! estimate itself, but the connected-component labelling and the robust
//! border statistics are sequential and cheap on the cell grid. This module
//! runs exactly that middle step of [`crate::reconstruct_opposed`] on a
//! downloaded cell grid and returns flat tables the executor can upload.

use crate::cells::CellSummaries;
use crate::region_correction::{RegionCorrections, SLOTS_PER_REGION};
use crate::regions::Regions;
use crate::{CancellationCheck, ChannelDetectionLevels, HighlightError};

pub use crate::region_correction::RegionRatio;

/// Number of border-correction slots per region label in
/// [`OpposedRegionTables::corrections`]: 3 target channels x 3 support sets.
pub const OPPOSED_SLOTS_PER_REGION: usize = SLOTS_PER_REGION;

/// Per-cell evidence of one logical 2x2 Bayer cell grid, in raster order.
///
/// `means[i]` is the mean of the unclipped, positive samples of each channel
/// in cell `i` (0 when there are none). Bits 0..3 of `flags[i]` mark the
/// channels with such a sample ("usable"), bits 3..6 the channels with a
/// suspected-clipped sample. A producer must use the same per-cell
/// arithmetic as the CPU (samples summed in raster order, divided by their
/// count) for the result to match [`crate::reconstruct_opposed`].
#[derive(Debug, Clone, PartialEq)]
pub struct OpposedCellGrid {
    pub width: usize,
    pub height: usize,
    pub means: Vec<[f32; 3]>,
    pub flags: Vec<u8>,
}

/// Region labels and resolved border corrections for an [`OpposedCellGrid`].
#[derive(Debug, Clone, PartialEq)]
pub struct OpposedRegionTables {
    /// Region label per cell in raster order (`0` = outside every region).
    pub labels: Vec<u32>,
    /// Number of regions; labels run `1..=region_count`.
    pub region_count: u32,
    /// `(region_count + 1) * OPPOSED_SLOTS_PER_REGION` entries; entry
    /// `label * 9 + channel * 3 + pattern` is the ratio for a
    /// `channel` target in region `label` (from interior evidence, the border
    /// ring or the image-wide pool, in that order), where `pattern` 0 and 1 are the single lower and
    /// higher opposing channel and 2 is both. Entries for label 0 are
    /// never looked up.
    pub corrections: Vec<Option<RegionRatio>>,
}

/// Segment the clipped cells of `grid` into regions and measure each
/// region's border corrections, exactly as [`crate::reconstruct_opposed`]
/// does between its cell and per-site steps.
pub fn opposed_region_tables(
    grid: OpposedCellGrid,
    levels: ChannelDetectionLevels,
    cancellation: &dyn CancellationCheck,
) -> Result<OpposedRegionTables, HighlightError> {
    levels.validate()?;
    let cells = grid.width.checked_mul(grid.height);
    if grid.width == 0
        || grid.height == 0
        || cells != Some(grid.means.len())
        || cells != Some(grid.flags.len())
    {
        return Err(HighlightError::Image(
            rohditor_image::ImageError::InvalidDimensions {
                width: grid.width,
                height: grid.height,
                row_stride: grid.width,
                reason: "cell grid size does not match its evidence".to_owned(),
            },
        ));
    }
    let summaries = CellSummaries::from_parts(grid.width, grid.height, grid.means, grid.flags);
    let regions = Regions::build(&summaries, cancellation)?;
    let corrections = RegionCorrections::build(&summaries, &regions, levels, cancellation)?;
    let region_count = regions.count();
    let entries = (region_count as usize + 1)
        .checked_mul(SLOTS_PER_REGION)
        .ok_or_else(|| crate::cells::allocation_error(usize::MAX))?;
    let mut table = Vec::new();
    table
        .try_reserve_exact(entries)
        .map_err(|_| crate::cells::allocation_error(entries))?;
    for label in 0..=region_count {
        for slot in 0..SLOTS_PER_REGION {
            table.push(corrections.lookup_slot(label, slot));
        }
    }
    Ok(OpposedRegionTables {
        labels: regions.into_labels(),
        region_count,
        corrections: table,
    })
}

/// Per-cell evidence of `mosaic`, exactly as [`crate::reconstruct_opposed`]
/// builds it. Useful as a reference for other producers.
pub fn opposed_cell_grid(
    mosaic: &rohditor_image::MosaicImage<f32>,
    levels: ChannelDetectionLevels,
) -> Result<OpposedCellGrid, HighlightError> {
    levels.validate()?;
    let summaries = CellSummaries::build(mosaic, levels, &|| false)?;
    let (width, height) = (summaries.width, summaries.height);
    let mut means = Vec::with_capacity(width * height);
    let mut flags = Vec::with_capacity(width * height);
    for y in 0..height {
        for x in 0..width {
            let cell = summaries.get(x, y);
            means.push(cell.means);
            flags.push(cell.flags);
        }
    }
    Ok(OpposedCellGrid {
        width,
        height,
        means,
        flags,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use rohditor_image::{BayerPattern, MosaicImage};

    const LEVELS: ChannelDetectionLevels = ChannelDetectionLevels {
        red: 1.0,
        green: 1.0,
        blue: 1.0,
    };

    /// A warm blob whose red and green clip in the middle of a 16x14
    /// mosaic, inside a bright shoulder that covers its border ring.
    fn blob() -> MosaicImage<f32> {
        let (width, height) = (16, 14);
        let pattern = BayerPattern::Rggb;
        let mut data = vec![0.0; width * height];
        for y in 0..height {
            for x in 0..width {
                let inside = (5..11).contains(&x) && (5..9).contains(&y);
                let near = (2..14).contains(&x) && (2..12).contains(&y);
                data[y * width + x] = match (pattern.color_at(x, y).channel_index(), inside, near) {
                    (0, true, _) => 1.5,
                    (1, true, _) => 1.2,
                    (2, true, _) => 0.6,
                    (0, false, true) => 0.9,
                    (1, false, true) => 0.7,
                    (2, false, true) => 0.5,
                    (channel, _, _) => [0.3, 0.25, 0.2][channel],
                };
            }
        }
        MosaicImage::new(width, height, width, pattern, data).expect("valid mosaic")
    }

    #[test]
    fn tables_label_the_blob_and_resolve_its_border() {
        let grid = opposed_cell_grid(&blob(), LEVELS).expect("grid");
        assert_eq!((grid.width, grid.height), (8, 7));
        let tables = opposed_region_tables(grid, LEVELS, &|| false).expect("tables");
        assert_eq!(tables.region_count, 1);
        assert_eq!(tables.labels.len(), 56);
        // Cell (3, 3) is inside the blob; the corner is outside the dilation.
        assert_eq!(tables.labels[3 * 8 + 3], 1);
        assert_eq!(tables.labels[0], 0);
        assert_eq!(tables.corrections.len(), 2 * OPPOSED_SLOTS_PER_REGION);
        // Red targets supported by blue alone (pattern 1: the higher
        // opposing channel) find border evidence.
        assert!(tables.corrections[OPPOSED_SLOTS_PER_REGION + 1].is_some());
    }

    #[test]
    fn mismatched_grid_is_rejected() {
        let grid = OpposedCellGrid {
            width: 2,
            height: 2,
            means: vec![[0.0; 3]; 3],
            flags: vec![0; 4],
        };
        assert!(opposed_region_tables(grid, LEVELS, &|| false).is_err());
    }
}
