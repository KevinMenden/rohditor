//! What the presence stage derives from the image size alone, for an implementation on another
//! device that has to repeat it exactly.

use super::blur::{GAUSSIAN_PASSES, gaussian_box_radii};
use super::dehaze::{airlight_cells, reduction_factor};
use super::local_contrast::{Band, CLARITY, TEXTURE};

/// The blur and the amount of texture or clarity at one image size.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct BandBlur {
    /// Radii of the successive box blurs, applied along both axes.
    pub box_radii: [usize; GAUSSIAN_PASSES],
    /// Factor on the slider amount.
    pub amount_scale: f32,
}

impl BandBlur {
    fn new(band: Band, long_edge: usize) -> Self {
        let (sigma, amount_scale) = band.sigma_and_amount_scale(long_edge);
        Self {
            box_radii: gaussian_box_radii(sigma),
            amount_scale,
        }
    }
}

/// The reduced image dehaze estimates the haze on.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct HazeGrid {
    pub width: usize,
    pub height: usize,
    /// Edge of the square block of pixels that one cell averages.
    pub cell: usize,
    /// How many cells define the atmospheric light (more on a tie).
    pub airlight_cells: usize,
}

/// Every size-dependent number of the presence stage.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PresenceSizes {
    pub texture: BandBlur,
    pub clarity: BandBlur,
    pub haze: HazeGrid,
}

impl PresenceSizes {
    /// The sizes for a `width` x `height` image, neither of them zero.
    #[must_use]
    pub fn new(width: usize, height: usize) -> Self {
        let long_edge = width.max(height);
        let cell = reduction_factor(long_edge);
        let (grid_width, grid_height) = (width.div_ceil(cell), height.div_ceil(cell));
        Self {
            texture: BandBlur::new(TEXTURE, long_edge),
            clarity: BandBlur::new(CLARITY, long_edge),
            haze: HazeGrid {
                width: grid_width,
                height: grid_height,
                cell,
                airlight_cells: airlight_cells(grid_width * grid_height),
            },
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sizes_follow_the_long_edge() {
        let landscape = PresenceSizes::new(6_000, 4_000);
        assert_eq!(landscape.haze.cell, 19);
        assert_eq!((landscape.haze.width, landscape.haze.height), (316, 211));
        assert_eq!(landscape.haze.airlight_cells, 133);
        assert_eq!(landscape.clarity.amount_scale, 1.0);
        let portrait = PresenceSizes::new(4_000, 6_000);
        assert_eq!(portrait.clarity, landscape.clarity);
        assert_eq!((portrait.haze.width, portrait.haze.height), (211, 316));
        // The texture blur of a small image is wider than intended, so its amount is smaller.
        assert!(PresenceSizes::new(1_000, 700).texture.amount_scale < 1.0);
    }
}
