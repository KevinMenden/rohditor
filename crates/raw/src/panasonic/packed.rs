//! The packed 12-bit sensor data of Panasonic RAW formats 3 and 4.
//!
//! The data comes in 16 KiB blocks. A block is stored rotated, and holds 1024
//! groups of 16 bytes, each of which codes 14 neighbouring photosites of a row
//! on its own. `rawler` 0.7.2 and 0.8.0 read the one group of a block that lies
//! across the rotation's seam with bytes of the next block, which changes two
//! or three photosites per block by 16 to 224 codes. Its fix is not released
//! yet; once it is, [`decode`] can go.

use rayon::prelude::*;
use thiserror::Error;

use crate::ImageRect;

/// Photosites per group.
pub(super) const GROUP_SITES: usize = 14;
const GROUP_BYTES: usize = 16;
const BLOCK_BYTES: usize = 0x4000;
const BLOCK_SITES: usize = BLOCK_BYTES / GROUP_BYTES * GROUP_SITES;
/// A stored block starts with the byte at this position of the unrotated one.
const ROTATION: usize = 0x2008;
/// The coding can overshoot the 12-bit range by a few codes.
const MAX_VALUE: i32 = 4095;

/// The file ends before its sensor data does.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Error)]
#[error("the sensor data is cut off: {actual} bytes of at least {expected}")]
pub(crate) struct PackedDataError {
    expected: usize,
    actual: usize,
}

/// Decode `sites` photosites (whole groups) from the start of `data`.
pub(super) fn decode(data: &[u8], sites: usize) -> Result<Vec<u16>, PackedDataError> {
    let expected = stored_bytes(sites);
    if data.len() < expected {
        return Err(PackedDataError {
            expected,
            actual: data.len(),
        });
    }
    let mut mosaic = vec![0; sites];
    mosaic
        .par_chunks_mut(BLOCK_SITES)
        .zip(data.par_chunks(BLOCK_BYTES))
        .for_each(|(sites, stored)| {
            // The last block may end with the file, after its last group.
            let mut block = [0; BLOCK_BYTES];
            block[..stored.len()].copy_from_slice(stored);
            block.rotate_right(ROTATION);
            let (groups, _) = block.as_chunks::<GROUP_BYTES>();
            for (sites, group) in sites.chunks_mut(GROUP_SITES).zip(groups) {
                sites.copy_from_slice(&decode_group(*group));
            }
        });
    Ok(mosaic)
}

/// The bytes from the start of the data to the end of its last group. A file
/// can end there, before its last block is full.
fn stored_bytes(sites: usize) -> usize {
    let whole_blocks = sites / BLOCK_SITES * BLOCK_BYTES;
    let rest = match (sites % BLOCK_SITES).div_ceil(GROUP_SITES) * GROUP_BYTES {
        0 => 0,
        // The first bytes of a block are stored last.
        bytes => (BLOCK_BYTES - ROTATION + bytes).min(BLOCK_BYTES),
    };
    whole_blocks + rest
}

/// Decode one group: its bits are read from the top of the little-endian
/// 128-bit number down. Photosites alternate between two colors; the first
/// nonzero one of each color is stored as 12 bits, and the later ones as 8-bit
/// differences, scaled by a shift that every third photosite sets.
fn decode_group(group: [u8; GROUP_BYTES]) -> [u16; GROUP_SITES] {
    let mut bits = u128::from_le_bytes(group);
    let mut take = |count: u32| {
        let value = (bits >> (u128::BITS - count)) as i32;
        bits <<= count;
        value
    };
    let mut shift = 0;
    let mut predicted = [0_i32; 2];
    let mut started = [false; 2];
    std::array::from_fn(|site| {
        if site % 3 == 2 {
            shift = 4 >> (3 - take(2));
        }
        let color = site % 2;
        let value = &mut predicted[color];
        if started[color] {
            let difference = take(8);
            if difference != 0 {
                *value -= 0x80 << shift;
                if *value < 0 || shift == 4 {
                    *value &= (1 << shift) - 1;
                }
                *value += difference << shift;
            }
        } else {
            let high = take(8);
            started[color] = high != 0;
            // The last photosite of a color stores its low bits in any case.
            if started[color] || site >= GROUP_SITES - 2 {
                *value = high << 4 | take(4);
            }
        }
        (*value).clamp(0, MAX_VALUE) as u16
    })
}

/// Fill the photosites of `area` that the camera marked as dead by storing 0
/// with the mean of the live ones of their color around them.
pub(super) fn fill_dead_sites(mosaic: &mut [u16], width: usize, area: ImageRect) {
    let rows = area.y..area.y + area.height;
    let columns = area.x..area.x + area.width;
    let dead: Vec<(usize, usize)> = rows
        .clone()
        .flat_map(|y| columns.clone().map(move |x| (x, y)))
        .filter(|(x, y)| mosaic[y * width + x] == 0)
        .collect();
    let filled: Vec<u16> = dead
        .iter()
        .map(|&(x, y)| {
            // The same color repeats every second row and column.
            let around = |center: usize| [center.checked_sub(2), Some(center), Some(center + 2)];
            let (sum, count) = around(y)
                .into_iter()
                .flatten()
                .filter(|y| rows.contains(y))
                .flat_map(|y| around(x).into_iter().flatten().map(move |x| (x, y)))
                .filter(|(x, _)| columns.contains(x))
                .map(|(x, y)| u32::from(mosaic[y * width + x]))
                .filter(|value| *value > 0)
                .fold((0, 0), |(sum, count), value| (sum + value, count + 1));
            sum.checked_div(count).unwrap_or(0) as u16
        })
        .collect();
    for ((x, y), value) in dead.into_iter().zip(filled) {
        mosaic[y * width + x] = value;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Packs fields of (value, bit count) into a group from its top bit down.
    fn group(fields: &[(u128, u32)]) -> [u8; GROUP_BYTES] {
        let (bits, used) = fields.iter().fold((0, 0), |(bits, used), (value, count)| {
            (bits << count | value, used + count)
        });
        assert_eq!(used, u128::BITS);
        bits.to_le_bytes()
    }

    /// A group whose two colors start at `first` and `second` and stay there.
    fn flat_group(first: u128, second: u128) -> [u8; GROUP_BYTES] {
        let mut fields = vec![(first >> 4, 8), (first & 15, 4)];
        fields.extend([(second >> 4, 8), (second & 15, 4)]);
        for site in 2..GROUP_SITES {
            if site % 3 == 2 {
                fields.push((0, 2));
            }
            fields.push((0, 8));
        }
        group(&fields)
    }

    /// One stored block with the given unrotated groups.
    fn stored(groups: impl Iterator<Item = [u8; GROUP_BYTES]>) -> Vec<u8> {
        let mut block: Vec<u8> = groups.flatten().collect();
        assert_eq!(block.len(), BLOCK_BYTES);
        block.rotate_left(ROTATION);
        block
    }

    #[test]
    fn differences_are_scaled_by_the_shift() {
        // Shift codes 0 to 3 stand for shifts of 0, 1, 2 and 4.
        let sites = decode_group(group(&[
            (0x12, 8),
            (0x3, 4), // site 0: 0x123
            (0x45, 8),
            (0x6, 4), // site 1: 0x456
            (0, 2),
            (0x82, 8), // site 2: +2
            (0x7e, 8), // site 3: -2
            (0, 8),    // site 4: unchanged
            (1, 2),
            (0x81, 8), // site 5: +1 << 1
            (0x83, 8), // site 6: +3 << 1
            (0, 8),
            (2, 2),
            (0x7f, 8), // site 8: would pass below 0, so it stores the high bits anew
            (0x90, 8), // site 9: +16 << 2
            (0, 8),
            (3, 2),
            (0x20, 8), // site 11: so does every difference at shift 4
            (0xff, 8), // site 12
            (0, 8),
        ]));

        assert_eq!(
            sites,
            [
                0x123, 0x456, 0x125, 0x454, 0x125, 0x456, 0x12b, 0x456, 0x1ff, 0x496, 0x1ff, 0x206,
                0xfff, 0x206
            ]
        );
    }

    #[test]
    fn a_color_starts_at_its_first_nonzero_site() {
        let sites = decode_group(group(&[
            (0, 8), // site 0: dead
            (0x10, 8),
            (0, 4), // site 1
            (0, 2),
            (0x20, 8),
            (5, 4), // site 2 starts the first color
            (0, 8),
            (0, 8),
            (0, 2),
            (0, 24),
            (0, 2),
            (0, 24),
            (0, 2),
            (0, 24),
        ]));

        assert_eq!(sites[..4], [0, 0x100, 0x205, 0x100]);
    }

    #[test]
    fn the_group_across_the_seam_stays_within_its_block() {
        // Every group has its own values, and the second block other ones.
        let value = |block: usize, group: usize| (0x100 + block * 0x800 + group) as u128;
        let data: Vec<u8> = (0..2)
            .flat_map(|block| {
                stored((0..1024).map(move |group| flat_group(value(block, group), 0x7f5)))
            })
            .collect();

        let sites = decode(&data, 2 * BLOCK_SITES).unwrap_or_default();

        assert_eq!(sites.len(), 2 * BLOCK_SITES);
        for (index, group) in sites.chunks(GROUP_SITES).enumerate() {
            let first = value(index / 1024, index % 1024) as u16;
            assert!(group.iter().step_by(2).all(|site| *site == first));
            assert!(group.iter().skip(1).step_by(2).all(|site| *site == 0x7f5));
        }
    }

    #[test]
    fn cut_off_data_is_an_error() {
        let data = stored((0..1024).map(|_| flat_group(0x200, 0x300)));

        assert!(decode(&data, BLOCK_SITES).is_ok());
        let end_of_next_group = BLOCK_BYTES + BLOCK_BYTES - ROTATION + GROUP_BYTES;
        assert_eq!(
            decode(&data, BLOCK_SITES + GROUP_SITES),
            Err(PackedDataError {
                expected: end_of_next_group,
                actual: BLOCK_BYTES,
            })
        );

        // A file may end with its last group instead of a full block.
        let two = [data.as_slice(), &data].concat();
        let sites = decode(&two[..end_of_next_group], BLOCK_SITES + GROUP_SITES);
        assert_eq!(
            sites.unwrap_or_default().get(BLOCK_SITES..),
            Some([0x200, 0x300].repeat(GROUP_SITES / 2).as_slice())
        );
    }

    #[test]
    fn dead_sites_take_the_mean_of_their_live_color_neighbours() {
        // 6x5, values by color; the dead sites are (2, 2) and its neighbour of
        // the same color (4, 2), and one outside the area.
        const WIDTH: usize = 6;
        let mut mosaic: Vec<u16> = (0..5 * WIDTH)
            .map(|index| match (index % WIDTH % 2, index / WIDTH % 2) {
                (0, 0) => 100 + index as u16,
                _ => 4000,
            })
            .collect();
        mosaic[2 * WIDTH + 2] = 0;
        mosaic[2 * WIDTH + 4] = 0;
        mosaic[5] = 0;
        let area = ImageRect {
            x: 0,
            y: 0,
            width: 5,
            height: 5,
        };

        fill_dead_sites(&mut mosaic, WIDTH, area);

        // Live: indices 0, 2, 4, 12, 24, 26, 28 around (2, 2), and 2, 4, 26,
        // 28 around (4, 2).
        assert_eq!(mosaic[2 * WIDTH + 2], 100 + 96 / 7);
        assert_eq!(mosaic[2 * WIDTH + 4], 100 + 60 / 4);
        assert_eq!(mosaic[5], 0);
    }
}
