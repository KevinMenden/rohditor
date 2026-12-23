//! Averages a frame into the reference where both show the same.
//!
//! As in the merge for less noise, the difference of a tile is split into spatial frequencies and
//! those that differ by more than noise are left out. A bright frame counts many times more than
//! the base in the shadows though, so that what remains of something that moved would show. A
//! tile that differs too much as a whole is therefore left out altogether.

use rustfft::num_complex::Complex;

use super::light::{Exposed, Light, Reference, trust};
use super::tile_sum::{TileSum, WeightedTile};
use crate::align::TileShifts;
use crate::noise::NoiseModel;
use crate::tiles::{TILE_SAMPLES, TileTransform, keep_matching};
use crate::{IsCancelled, MergeError};

/// The strength of the merge, as the factor on the noise variance.
const STRENGTH: f32 = 8.0;
/// The mean squared difference of a tile as a multiple of what noise alone gives. Up to the first
/// value the tile counts fully, from the second one on not at all.
const SAME: f32 = 2.0;
const OTHER: f32 = 6.0;
/// Tiles with fewer blocks that both frames recorded are left out.
const MIN_BLOCKS: usize = 16;

/// The frame that is added, and how to compare it.
pub(super) struct Addition<'a> {
    pub(super) frame: &'a Exposed<'a>,
    pub(super) shifts: &'a TileShifts,
    /// Of the base, per site.
    pub(super) base_noise: &'a [NoiseModel; 4],
    /// Of the frame, per site and by the light.
    pub(super) noise: &'a [NoiseModel; 4],
}

/// Adds the differences of the frame from the `reference` to `sum`. Their weight is relative to
/// that of the reference.
pub(super) fn add(
    sum: &mut TileSum,
    reference: &Reference,
    addition: &Addition,
    is_cancelled: IsCancelled,
) -> Result<(), MergeError> {
    let transform = TileTransform::new();
    sum.add(
        is_cancelled,
        || vec![Complex::default(); transform.scratch_len()],
        |scratch, at| addition.tile(reference, at, &transform, scratch),
    )
}

impl Addition<'_> {
    fn tile(
        &self,
        reference: &Reference,
        at: [usize; 2],
        transform: &TileTransform,
        scratch: &mut [Complex<f32>],
    ) -> Option<WeightedTile> {
        let light = self.frame.tile(at, self.shifts.get(at[0], at[1]));
        let own = reference.tile(at);
        // Two sites in each, as the real and the imaginary part.
        let mut pairs = [[Complex::default(); TILE_SAMPLES]; 2];
        let mut weights = [0.0_f32; TILE_SAMPLES];
        let mut means: Light = [0.0; 4];
        let mut squares: Light = [0.0; 4];
        let (mut count, mut white) = (0, 0.0_f32);
        for (i, (own, light)) in own.into_iter().zip(light).enumerate() {
            let (Some(own), (light, true)) = (own, light) else {
                continue;
            };
            weights[i] = own.trust * trust(light, self.frame.white());
            if weights[i] <= 0.0 {
                continue;
            }
            let difference: Light = std::array::from_fn(|site| light[site] - own.light[site]);
            for site in 0..4 {
                means[site] += own.light[site];
                squares[site] += difference[site] * difference[site];
            }
            for (pair, tile) in pairs.iter_mut().enumerate() {
                tile[i] = Complex::new(difference[2 * pair], difference[2 * pair + 1]);
            }
            count += 1;
            white = white.max(own.white);
        }
        if count < MIN_BLOCKS {
            return None;
        }

        let own_variance: Light = std::array::from_fn(|site| {
            // The reference may come from a darker frame, which has more noise.
            let exposure = 1.0 / white;
            let noise = self.base_noise[site].exposed(exposure, 1.0);
            noise.variance(means[site] / count as f32)
        });
        let variance: Light =
            std::array::from_fn(|site| self.noise[site].variance(means[site] / count as f32));
        let (own_sum, sum) = (
            own_variance.iter().sum::<f32>(),
            variance.iter().sum::<f32>(),
        );
        if sum <= 0.0 {
            // Without noise there is nothing to gain.
            return None;
        }
        let off = (0..4)
            .map(|site| squares[site] / (own_variance[site] + variance[site]))
            .sum::<f32>()
            / (4 * count) as f32;
        let weight = own_sum / sum * ((OTHER - off) / (OTHER - SAME)).clamp(0.0, 1.0);
        if weight <= 0.0 {
            return None;
        }

        for (pair, tile) in pairs.iter_mut().enumerate() {
            let kept_variance = [2 * pair, 2 * pair + 1]
                .map(|site| STRENGTH * (own_variance[site] + variance[site]) * count as f32);
            transform.forward(tile, scratch);
            keep_matching(tile, kept_variance);
            transform.inverse(tile, scratch);
        }
        Some(std::array::from_fn(|i| {
            let weight = weight * weights[i];
            let [first, second] = [pairs[0][i], pairs[1][i]];
            let values = [first.re, first.im, second.re, second.im];
            (values.map(|value| weight * value), weight)
        }))
    }
}
