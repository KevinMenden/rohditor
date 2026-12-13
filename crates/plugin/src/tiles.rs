//! Tile geometry: splitting a frame into core tiles, gathering a padded tile with
//! clamp-to-edge halo (`wit/README.md`, section 4), and writing a core tile back.

use rohditor_image::LinearRgbImage;

/// Default edge length of a core tile, in pixels.
pub const DEFAULT_TILE_SIZE: u32 = 256;

/// A core tile of the frame, in pixels.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct TileRect {
    pub x: u32,
    pub y: u32,
    pub width: u32,
    pub height: u32,
}

/// Non-overlapping tiles of at most `tile_size` square covering a `width` x `height` frame,
/// row by row. Edge tiles are smaller.
pub(crate) fn tile_grid(width: u32, height: u32, tile_size: u32) -> Vec<TileRect> {
    let tile_size = tile_size.max(1);
    let mut tiles = Vec::new();
    for y in (0..height).step_by(tile_size as usize) {
        for x in (0..width).step_by(tile_size as usize) {
            tiles.push(TileRect {
                x,
                y,
                width: tile_size.min(width - x),
                height: tile_size.min(height - y),
            });
        }
    }
    tiles
}

/// Number of `f32` samples in `rect` padded by `margin` on every side, or `None` on overflow.
pub(crate) fn padded_len(rect: TileRect, margin: u32) -> Option<usize> {
    let pad = (margin as usize).checked_mul(2)?;
    let width = (rect.width as usize).checked_add(pad)?;
    let height = (rect.height as usize).checked_add(pad)?;
    width.checked_mul(height)?.checked_mul(3)
}

/// Copy `rect` of `frame`, padded by `margin` with clamp-to-edge samples, into `out`
/// (cleared first) as row-major interleaved RGB.
pub(crate) fn gather(frame: &LinearRgbImage<f32>, rect: TileRect, margin: u32, out: &mut Vec<f32>) {
    out.clear();
    out.reserve(padded_len(rect, margin).unwrap_or(0));
    let data = frame.data();
    let stride = frame.row_stride();
    let last_x = frame.width() as i64 - 1;
    let last_y = frame.height() as i64 - 1;
    let margin = i64::from(margin);
    let padded_width = i64::from(rect.width) + 2 * margin;
    let padded_height = i64::from(rect.height) + 2 * margin;
    for py in 0..padded_height {
        let sy = (i64::from(rect.y) + py - margin).clamp(0, last_y) as usize;
        let row = &data[sy * stride..];
        // The interior of a row is one contiguous copy; only the halo columns are clamped.
        let first = i64::from(rect.x) - margin;
        let left = (-first).clamp(0, padded_width);
        let right_start = (last_x + 1 - first).clamp(left, padded_width);
        for _ in 0..left {
            out.extend_from_slice(&row[..3]);
        }
        let start = (first + left) as usize * 3;
        let end = (first + right_start) as usize * 3;
        out.extend_from_slice(&row[start..end]);
        let edge = last_x as usize * 3;
        for _ in right_start..padded_width {
            out.extend_from_slice(&row[edge..edge + 3]);
        }
    }
}

/// Write the core tile `tile` (row-major RGB of `rect`) into a tightly packed frame `width`
/// pixels wide.
pub(crate) fn scatter(frame: &mut [f32], width: u32, rect: TileRect, tile: &[f32]) {
    let row_len = rect.width as usize * 3;
    for (row, source) in tile.chunks_exact(row_len).enumerate() {
        let start = ((rect.y as usize + row) * width as usize + rect.x as usize) * 3;
        frame[start..start + row_len].copy_from_slice(source);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rohditor_image::LinearRgbSpace;

    /// A frame whose samples encode their position: `(x, y, 100 + x * y)`.
    fn coded_frame(width: usize, height: usize, stride: usize) -> LinearRgbImage<f32> {
        let mut data = vec![-1.0; stride * height];
        for y in 0..height {
            for x in 0..width {
                let i = y * stride + x * 3;
                data[i..i + 3].copy_from_slice(&[x as f32, y as f32, 100.0 + (x * y) as f32]);
            }
        }
        LinearRgbImage::new(width, height, stride, LinearRgbSpace::Rec2020D65, data).unwrap()
    }

    #[test]
    fn the_grid_covers_the_frame_once_with_smaller_edge_tiles() {
        let tiles = tile_grid(5, 3, 2);
        assert_eq!(tiles.len(), 6);
        assert_eq!(
            tiles[2],
            TileRect {
                x: 4,
                y: 0,
                width: 1,
                height: 2,
            }
        );
        let area: u32 = tiles.iter().map(|t| t.width * t.height).sum();
        assert_eq!(area, 15);
    }

    #[test]
    fn gather_pads_with_clamped_edges_and_respects_the_row_stride() {
        // 4 x 3 frame with 2 extra samples of row padding, tile at the top-right corner.
        let frame = coded_frame(4, 3, 14);
        let rect = TileRect {
            x: 2,
            y: 0,
            width: 2,
            height: 2,
        };
        let mut out = Vec::new();
        gather(&frame, rect, 2, &mut out);
        assert_eq!(out.len(), padded_len(rect, 2).unwrap());
        let padded_width = 6;
        let at = |px: usize, py: usize| &out[(py * padded_width + px) * 3..][..2];
        // Padded (0, 0) is frame (0, -2) -> clamped to (0, 0).
        assert_eq!(at(0, 0), [0.0, 0.0]);
        // Core (0, 0) is frame (2, 0).
        assert_eq!(at(2, 2), [2.0, 0.0]);
        // Right halo clamps to the last column; bottom halo reaches row 2 then clamps.
        assert_eq!(at(5, 5), [3.0, 2.0]);
        assert_eq!(at(3, 4), [3.0, 2.0]);
        assert_eq!(at(1, 3), [1.0, 1.0]);
    }

    #[test]
    fn gather_pads_a_frame_smaller_than_the_margin() {
        let frame = coded_frame(1, 2, 3);
        let rect = TileRect {
            x: 0,
            y: 0,
            width: 1,
            height: 2,
        };
        let mut out = Vec::new();
        gather(&frame, rect, 3, &mut out);
        assert_eq!(out.len(), 7 * 8 * 3);
        let (pixels, _) = out.as_chunks::<3>();
        assert!(pixels.iter().all(|p| p[0] == 0.0 && p[2] == 100.0));
        assert_eq!(out[(7 * 7 + 6) * 3 + 1], 1.0);
    }

    #[test]
    fn gather_without_margin_copies_the_core_and_scatter_puts_it_back() {
        let frame = coded_frame(5, 4, 15);
        let mut rebuilt = vec![0.0; 5 * 4 * 3];
        let mut tile = Vec::new();
        for rect in tile_grid(5, 4, 3) {
            gather(&frame, rect, 0, &mut tile);
            scatter(&mut rebuilt, 5, rect, &tile);
        }
        assert_eq!(rebuilt, frame.data());
    }
}
