//! Pixel access for a padded **Working space** tile.
//!
//! A [`Tile`] holds the core region `x..x + width`, `y..y + height` of the current frame plus a
//! clamp-to-edge halo of `margin` pixels on every side. Pixels are interleaved linear
//! Rec.2020/D65 `f32` RGB, unbounded: samples can be negative or above 1.

use crate::Tile;

/// One linear Rec.2020/D65 pixel.
pub type Rgb = [f32; 3];

/// Rec.2020 luminance weights (`Y = 0.2627 R + 0.6780 G + 0.0593 B`).
const REC2020_LUMA: Rgb = [0.2627, 0.6780, 0.0593];

/// The Rec.2020 luminance of a linear pixel.
pub fn luminance(rgb: Rgb) -> f32 {
    rgb[0] * REC2020_LUMA[0] + rgb[1] * REC2020_LUMA[1] + rgb[2] * REC2020_LUMA[2]
}

impl Tile {
    /// Width of the padded input, `width + 2 * margin`.
    pub fn padded_width(&self) -> u32 {
        self.width + 2 * self.margin
    }

    /// Height of the padded input, `height + 2 * margin`.
    pub fn padded_height(&self) -> u32 {
        self.height + 2 * self.margin
    }

    /// The padded input pixel at `(px, py)`, with `0 <= px < padded_width()` and
    /// `0 <= py < padded_height()`. Core pixel `(cx, cy)` is padded pixel
    /// `(cx + margin, cy + margin)`.
    pub fn padded(&self, px: u32, py: u32) -> Rgb {
        let i = (py as usize * self.padded_width() as usize + px as usize) * 3;
        [self.pixels[i], self.pixels[i + 1], self.pixels[i + 2]]
    }

    /// The input pixel at core position `(cx, cy)`, with `0 <= cx < width` and `0 <= cy < height`.
    pub fn core(&self, cx: u32, cy: u32) -> Rgb {
        self.padded(cx + self.margin, cy + self.margin)
    }

    /// Build the output by mapping every core pixel, row by row. `f` gets the input pixel and
    /// its position in the frame (`x + cx`, `y + cy`); the result has the `width * height * 3`
    /// samples the host expects.
    pub fn map_core(&self, mut f: impl FnMut(Rgb, u32, u32) -> Rgb) -> Vec<f32> {
        let mut out = Vec::with_capacity(self.width as usize * self.height as usize * 3);
        for cy in 0..self.height {
            for cx in 0..self.width {
                out.extend_from_slice(&f(self.core(cx, cy), self.x + cx, self.y + cy));
            }
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A 3 x 2 core at (5, 7) with a margin of 1: a padded 5 x 4 tile whose pixel `(px, py)` is
    /// `[px, py, 10 * py + px]`.
    fn tile() -> Tile {
        let mut pixels = Vec::new();
        for py in 0..4 {
            for px in 0..5 {
                pixels.extend_from_slice(&[px as f32, py as f32, (10 * py + px) as f32]);
            }
        }
        Tile {
            x: 5,
            y: 7,
            width: 3,
            height: 2,
            full_width: 20,
            full_height: 10,
            margin: 1,
            pixels,
        }
    }

    #[test]
    fn core_pixels_skip_the_margin() {
        let tile = tile();
        assert_eq!((tile.padded_width(), tile.padded_height()), (5, 4));
        assert_eq!(tile.padded(4, 3), [4.0, 3.0, 34.0]);
        assert_eq!(tile.core(0, 0), [1.0, 1.0, 11.0]);
        assert_eq!(tile.core(2, 1), [3.0, 2.0, 23.0]);
    }

    #[test]
    fn map_core_passes_frame_positions_row_by_row_and_returns_only_the_core() {
        let tile = tile();
        let out = tile.map_core(|rgb, x, y| [rgb[2], x as f32, y as f32]);
        #[rustfmt::skip]
        let expected = vec![
            11.0, 5.0, 7.0, 12.0, 6.0, 7.0, 13.0, 7.0, 7.0,
            21.0, 5.0, 8.0, 22.0, 6.0, 8.0, 23.0, 7.0, 8.0,
        ];
        assert_eq!(out, expected);
    }
}
