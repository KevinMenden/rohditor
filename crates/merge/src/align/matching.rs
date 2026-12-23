//! Comparing a square tile of the base with places in another frame.

use crate::noise::NoiseModel;
use crate::pyramid::Image;

/// A whole-pixel shift, x before y.
pub(crate) type Shift = [i32; 2];

/// A square of the base at one pyramid level. It may reach past the image, whose edge pixels
/// then repeat.
#[derive(Clone, Copy)]
pub(super) struct Tile<'a> {
    pub(super) base: &'a Image,
    pub(super) other: &'a Image,
    pub(super) x: i32,
    pub(super) y: i32,
    pub(super) size: usize,
}

impl Tile<'_> {
    /// Mean squared difference between the tile and the place `shift` away in the other frame.
    pub(super) fn difference(&self, shift: Shift) -> f32 {
        let (x, y) = (self.x + shift[0], self.y + shift[1]);
        let sum = if self.is_inside(self.x, self.y) && self.is_inside(x, y) {
            self.sum_inside(x as usize, y as usize)
        } else {
            self.sum_clamped(x, y)
        };
        sum / (self.size * self.size) as f32
    }

    /// The best shift within `radius` of `center`, and its difference. The nearest wins a tie.
    pub(super) fn search(&self, center: Shift, radius: i32) -> (Shift, f32) {
        let mut best = (center, self.difference(center));
        for dy in -radius..=radius {
            for dx in -radius..=radius {
                let shift = [center[0] + dx, center[1] + dy];
                let difference = self.difference(shift);
                if difference < best.1 {
                    best = (shift, difference);
                }
            }
        }
        best
    }

    /// [`difference_noise`] of this tile, with the base at pyramid level `level`.
    pub(super) fn difference_noise(&self, noise: &NoiseModel, level: usize) -> f32 {
        difference_noise(noise, level, self.mean(), (self.size * self.size) as f32)
    }

    fn mean(&self) -> f32 {
        let mut sum = 0.0;
        for y in 0..self.size as i32 {
            for x in 0..self.size as i32 {
                sum += clamped(self.base, self.x + x, self.y + y);
            }
        }
        sum / (self.size * self.size) as f32
    }

    fn is_inside(&self, x: i32, y: i32) -> bool {
        let size = self.size as i32;
        x >= 0
            && y >= 0
            && x + size <= self.base.width() as i32
            && y + size <= self.base.height() as i32
    }

    fn sum_inside(&self, x: usize, y: usize) -> f32 {
        let width = self.base.width();
        let (own_x, own_y) = (self.x as usize, self.y as usize);
        let mut sum = 0.0;
        for row in 0..self.size {
            let own = &self.base.data()[(own_y + row) * width + own_x..][..self.size];
            let other = &self.other.data()[(y + row) * width + x..][..self.size];
            // Eight running sums let the compiler use vector instructions.
            let mut lanes = [0.0_f32; 8];
            for (own, other) in own.as_chunks::<8>().0.iter().zip(other.as_chunks::<8>().0) {
                for lane in 0..8 {
                    let difference = own[lane] - other[lane];
                    lanes[lane] += difference * difference;
                }
            }
            sum += lanes.iter().sum::<f32>();
        }
        sum
    }

    fn sum_clamped(&self, x: i32, y: i32) -> f32 {
        let mut sum = 0.0;
        for dy in 0..self.size as i32 {
            for dx in 0..self.size as i32 {
                let own = clamped(self.base, self.x + dx, self.y + dy);
                let difference = own - clamped(self.other, x + dx, y + dy);
                sum += difference * difference;
            }
        }
        sum
    }
}

/// By how much noise alone makes the mean squared difference of `samples` samples vary between
/// two shifts: its standard deviation, at pyramid level `level` for samples around `brightness`.
pub(super) fn difference_noise(
    noise: &NoiseModel,
    level: usize,
    brightness: f32,
    samples: f32,
) -> f32 {
    // Each level averages four samples of the one before.
    let variance = noise.variance(brightness) / (1_u32 << (2 * level)) as f32;
    // The squared difference of two noisy samples has mean 2v and standard deviation √8 v.
    8.0_f32.sqrt() * variance / samples.sqrt()
}

fn clamped(image: &Image, x: i32, y: i32) -> f32 {
    let x = x.clamp(0, image.width() as i32 - 1) as usize;
    let y = y.clamp(0, image.height() as i32 - 1) as usize;
    image.data()[y * image.width() + x]
}
