//! The mosaic as tiles of lossless JPEG, each compressed on its own.

use std::io::{Seek, Write};

use rawler::formats::tiff::CompressionMethod;
use rawler::formats::tiff::writer::{DirectoryWriter, TiffWriter};
use rawler::ljpeg92::LjpegCompressor;
use rawler::tags::TiffCommonTag;
use rayon::prelude::*;

use super::{DngWriteError, MosaicLayout};

/// Width and height of a tile, in photosites. TIFF wants multiples of 16.
const TILE: usize = 256;
/// Two photosites of a row make one JPEG pixel of two components, so that each is predicted from
/// its neighbor of the same color.
const COMPONENTS: usize = 2;
/// Predict from the left.
const PREDICTOR: u8 = 1;
const BITS: u8 = 16;

/// Compress `samples` (rows of `layout.row_stride`) into tiles, row by row.
pub(super) fn compress(
    samples: &[u16],
    layout: &MosaicLayout,
) -> Result<Vec<Vec<u8>>, DngWriteError> {
    let columns = layout.width.div_ceil(TILE);
    let rows = layout.height.div_ceil(TILE);
    (0..columns * rows)
        .into_par_iter()
        .map(|index| {
            let tile = tile(samples, layout, index % columns, index / columns);
            LjpegCompressor::new(
                &tile,
                TILE / COMPONENTS,
                TILE,
                COMPONENTS,
                BITS,
                PREDICTOR,
                0,
                0,
            )
            .and_then(LjpegCompressor::encode)
            .map_err(|error| DngWriteError::Encoding {
                reason: error.to_string(),
            })
        })
        .collect()
}

/// One tile's samples. Beyond the mosaic's right and bottom edges the last two photosites repeat,
/// which keeps the colors in place and compresses to almost nothing.
fn tile(samples: &[u16], layout: &MosaicLayout, column: usize, row: usize) -> Vec<u16> {
    let mut tile = Vec::with_capacity(TILE * TILE);
    for y in 0..TILE {
        let start = inside(row * TILE + y, layout.height) * layout.row_stride;
        let line = &samples[start..start + layout.width];
        tile.extend((0..TILE).map(|x| line[inside(column * TILE + x, layout.width)]));
    }
    tile
}

/// `position`, or the last one of the same parity below `size`.
fn inside(position: usize, size: usize) -> usize {
    if position < size {
        return position;
    }
    let past = position - size;
    // A mosaic one photosite wide has no second one to repeat.
    size.saturating_sub(2 - past % 2)
}

/// Write the tiles and the tags that describe them.
pub(super) fn write<W: Write + Seek>(
    tiff: &mut TiffWriter<W>,
    ifd: &mut DirectoryWriter,
    tiles: &[Vec<u8>],
) -> Result<(), DngWriteError> {
    let offsets = tiles
        .iter()
        .map(|tile| tiff.write_data(tile))
        .collect::<Result<Vec<u32>, _>>()?;
    let sizes = tiles
        .iter()
        .map(|tile| tile.len() as u32)
        .collect::<Vec<_>>();
    ifd.add_tag(TiffCommonTag::BitsPerSample, u16::from(BITS));
    ifd.add_tag(TiffCommonTag::Compression, CompressionMethod::ModernJPEG);
    ifd.add_tag(TiffCommonTag::TileWidth, TILE as u32);
    ifd.add_tag(TiffCommonTag::TileLength, TILE as u32);
    ifd.add_tag(TiffCommonTag::TileOffsets, &offsets);
    ifd.add_tag(TiffCommonTag::TileByteCounts, &sizes);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::inside;

    #[test]
    fn positions_past_the_edge_repeat_the_last_two_photosites() {
        let positions = |size| (4..9).map(move |x| inside(x, size)).collect::<Vec<_>>();
        assert_eq!(positions(6), [4, 5, 4, 5, 4]);
        assert_eq!(positions(5), [4, 3, 4, 3, 4]);
        assert_eq!(inside(3, 1), 0);
    }
}
