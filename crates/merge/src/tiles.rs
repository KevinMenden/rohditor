//! The square tiles that frames are merged in, and their Fourier transform.

use std::sync::Arc;

use rustfft::num_complex::Complex;
use rustfft::{Fft, FftPlanner};

/// Side of a merge tile and the distance between two tiles, in site-plane pixels.
pub(crate) const TILE: usize = 16;
pub(crate) const TILE_STEP: usize = TILE / 2;
pub(crate) const TILE_SAMPLES: usize = TILE * TILE;

/// The weight of a tile's rows and columns, which lets overlapping tiles blend.
pub(crate) fn blend_window() -> [f32; TILE] {
    // The raised cosine and its copy half a tile away add up to 1.
    std::array::from_fn(|i| {
        let angle = std::f32::consts::TAU * (i as f32 + 0.5) / TILE as f32;
        0.5 - 0.5 * angle.cos()
    })
}

/// Scales every frequency of two sites' differences by how well it matches the noise.
/// `kept_variance` is the `s v` of the [`combine`](crate::combine) documentation, for each site.
///
/// The two sites were transformed together, one as the real part and one as the imaginary part.
/// The transform of a real image is the same at opposite frequencies apart from a sign, which
/// tells the two apart again.
pub(crate) fn keep_matching(tile: &mut [Complex<f32>; TILE_SAMPLES], kept_variance: [f32; 2]) {
    let keep = |value: Complex<f32>, variance: f32| {
        // Without noise, only equal samples match.
        let sum = value.norm_sqr() + variance;
        if sum > 0.0 {
            value * (variance / sum)
        } else {
            value
        }
    };
    let i = Complex::new(0.0, 1.0);
    for y in 0..TILE {
        for x in 0..TILE {
            let index = y * TILE + x;
            let opposite = (TILE - y) % TILE * TILE + (TILE - x) % TILE;
            if opposite < index {
                continue;
            }
            let (value, mirrored) = (tile[index], tile[opposite].conj());
            let first = keep((value + mirrored) * 0.5, kept_variance[0]);
            let second = keep((value - mirrored) * 0.5 * -i, kept_variance[1]);
            tile[index] = first + second * i;
            tile[opposite] = first.conj() + second.conj() * i;
        }
    }
}

/// The two-dimensional Fourier transform of a tile. The frequencies come out with rows and
/// columns swapped, which [`keep_matching`] does not mind and `inverse` undoes.
pub(crate) struct TileTransform {
    forward: Arc<dyn Fft<f32>>,
    inverse: Arc<dyn Fft<f32>>,
}

impl TileTransform {
    pub(crate) fn new() -> Self {
        let mut planner = FftPlanner::new();
        Self {
            forward: planner.plan_fft_forward(TILE),
            inverse: planner.plan_fft_inverse(TILE),
        }
    }

    pub(crate) fn scratch_len(&self) -> usize {
        self.forward
            .get_inplace_scratch_len()
            .max(self.inverse.get_inplace_scratch_len())
    }

    pub(crate) fn forward(
        &self,
        tile: &mut [Complex<f32>; TILE_SAMPLES],
        scratch: &mut [Complex<f32>],
    ) {
        self.forward.process_with_scratch(tile, scratch);
        transpose(tile);
        self.forward.process_with_scratch(tile, scratch);
    }

    pub(crate) fn inverse(
        &self,
        tile: &mut [Complex<f32>; TILE_SAMPLES],
        scratch: &mut [Complex<f32>],
    ) {
        self.inverse.process_with_scratch(tile, scratch);
        transpose(tile);
        self.inverse.process_with_scratch(tile, scratch);
        for sample in tile.iter_mut() {
            *sample *= 1.0 / TILE_SAMPLES as f32;
        }
    }
}

fn transpose(tile: &mut [Complex<f32>; TILE_SAMPLES]) {
    for y in 0..TILE {
        for x in y + 1..TILE {
            tile.swap(y * TILE + x, x * TILE + y);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::Gauss;

    fn noise_tile() -> [Complex<f32>; TILE_SAMPLES] {
        let mut gauss = Gauss(3);
        std::array::from_fn(|_| Complex::new(gauss.next(), 3.0 * gauss.next()))
    }

    fn run(tile: &mut [Complex<f32>; TILE_SAMPLES], kept_variance: [f32; 2]) {
        let transform = TileTransform::new();
        let mut scratch = vec![Complex::default(); transform.scratch_len()];
        transform.forward(tile, &mut scratch);
        keep_matching(tile, kept_variance);
        transform.inverse(tile, &mut scratch);
    }

    #[test]
    fn a_strong_merge_keeps_the_whole_difference_in_place() {
        let original = noise_tile();
        let mut tile = original;
        run(&mut tile, [1e9; 2]);
        for (value, original) in tile.iter().zip(&original) {
            assert!((value - original).norm() < 1e-3, "{value} {original}");
        }
    }

    #[test]
    fn the_two_sites_of_a_tile_do_not_mix() {
        let original = noise_tile();
        let mut tile = original;
        run(&mut tile, [1e9, 0.0]);
        for (value, original) in tile.iter().zip(&original) {
            assert!((value.re - original.re).abs() < 1e-3);
            assert!(value.im.abs() < 1e-3);
        }
    }

    #[test]
    fn a_frequency_that_does_not_match_leaves_the_others_alone() {
        // Weak noise, and a strong stripe pattern in one site.
        let mut gauss = Gauss(5);
        let noise: [f32; TILE_SAMPLES] = std::array::from_fn(|_| gauss.next());
        let stripes = |i: usize| 100.0 * (std::f32::consts::TAU * (i % TILE) as f32 / 4.0).cos();
        let mut tile = std::array::from_fn(|i| Complex::new(noise[i] + stripes(i), noise[i]));
        run(&mut tile, [100.0 * TILE_SAMPLES as f32; 2]);

        let left: f32 = tile.iter().map(|value| value.re * value.re).sum();
        let kept: f32 = tile.iter().map(|value| value.im * value.im).sum();
        assert!((0.85..1.15).contains(&(left / kept)), "{left} {kept}");
    }
}
