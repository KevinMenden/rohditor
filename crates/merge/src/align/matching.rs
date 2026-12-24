//! Comparing a square tile of the base with places in another frame.

use crate::noise::NoiseModel;
use crate::pyramid::{Image, WHOLE};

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

    /// The [`PairNoise`] of this tile and the place `shift` away, at pyramid level `level`.
    pub(super) fn difference_noise(&self, shift: Shift, noise: &NoiseModel, level: usize) -> f32 {
        let (x, y) = (self.x + shift[0], self.y + shift[1]);
        let mut pairs = PairNoise::default();
        if self.is_inside(self.x, self.y) && self.is_inside(x, y) {
            for row in 0..self.size {
                let own = [self.x as usize, self.y as usize + row];
                pairs.add_row(
                    self.base,
                    own,
                    self.other,
                    [x as usize, y as usize + row],
                    self.size,
                );
            }
        } else {
            for dy in 0..self.size as i32 {
                for dx in 0..self.size as i32 {
                    let own = nearest(self.base, self.x + dx, self.y + dy);
                    let other = nearest(self.other, x + dx, y + dy);
                    pairs.add_row(self.base, own, self.other, other, 1);
                }
            }
        }
        pairs.deviation(noise, level)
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

/// By how much noise alone makes the mean squared difference of pairs of pixels, one in each
/// image, vary between two shifts.
///
/// What was cut off at the ceiling has no noise. In a photo that clips nearly everywhere,
/// counting it would hide the little texture that is left.
#[derive(Default)]
pub(super) struct PairNoise {
    samples: usize,
    /// The sums of the share of each pair that was recorded, and of its square.
    shares: f32,
    squares: f32,
    /// The sum of the base's brightness times that share.
    brightness: f32,
}

impl PairNoise {
    /// Adds `count` pairs in a row, from a position in each image on.
    pub(super) fn add_row(
        &mut self,
        base: &Image,
        own: [usize; 2],
        other: &Image,
        others: [usize; 2],
        count: usize,
    ) {
        self.samples += count;
        let brightness = &base.row(own[1])[own[0]..][..count];
        let recorded = (base.recorded(own, count)).zip(other.recorded(others, count));
        let Some((own, others)) = recorded else {
            self.shares += count as f32;
            self.squares += count as f32;
            self.brightness += brightness.iter().sum::<f32>();
            return;
        };
        for (brightness, (own, others)) in brightness.iter().zip(own.iter().zip(others)) {
            let share = (f32::from(*own) + f32::from(*others)) / (2.0 * f32::from(WHOLE));
            self.shares += share;
            self.squares += share * share;
            self.brightness += share * brightness;
        }
    }

    /// The standard deviation of the mean squared difference at pyramid level `level`.
    pub(super) fn deviation(&self, noise: &NoiseModel, level: usize) -> f32 {
        if self.shares <= 0.0 {
            return 0.0;
        }
        // Each level averages four samples of the one before.
        let variance =
            noise.variance(self.brightness / self.shares) / (1_u32 << (2 * level)) as f32;
        // The squared difference of two noisy samples has mean 2v and standard deviation √8 v.
        8.0_f32.sqrt() * variance * self.squares.sqrt() / self.samples as f32
    }
}

fn clamped(image: &Image, x: i32, y: i32) -> f32 {
    let [x, y] = nearest(image, x, y);
    image.data()[y * image.width() + x]
}

/// The pixel of the image that is nearest to a position.
fn nearest(image: &Image, x: i32, y: i32) -> [usize; 2] {
    [
        x.clamp(0, image.width() as i32 - 1) as usize,
        y.clamp(0, image.height() as i32 - 1) as usize,
    ]
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::pyramid::Pyramid;
    use crate::site_planes::SitePlanes;
    use crate::test_support::{Scene, WHITE};

    #[test]
    fn pairs_that_are_cut_off_have_no_noise() {
        // An even gray whose left half clips.
        let mut frame = Scene {
            contrast: 0.0,
            ..Scene::default()
        }
        .frame(160, 80);
        frame.mosaic = (frame.mosaic.iter().enumerate())
            .map(|(i, sample)| if i % 160 < 80 { WHITE as u16 } else { *sample })
            .collect();
        let planes = SitePlanes::new(&frame).unwrap();
        let pyramid = Pyramid::with_ceiling(&planes, 1.0, 0.9, &|| false).unwrap();
        let image = &pyramid.levels()[0];
        let noise = NoiseModel::even(1e-4);
        let deviation = |x: usize, count: usize| {
            let mut pairs = PairNoise::default();
            pairs.add_row(image, [x, 0], image, [x, 0], count);
            pairs.deviation(&noise, 0)
        };

        assert_eq!(deviation(0, 40), 0.0);
        // √8 v / √n for 32 pairs with noise.
        assert!((deviation(40, 32) / 5e-5 - 1.0).abs() < 1e-3);
        // As many without noise halve the mean.
        assert!((deviation(8, 64) / 2.5e-5 - 1.0).abs() < 1e-3);
    }
}
