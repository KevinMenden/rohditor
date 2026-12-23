//! Replaces what clips in the filled base with a darker frame.

use super::light::{Block, Exposed, FilledBase, Light, trust};
use super::tile_sum::TileSum;
use crate::align::TileShifts;
use crate::noise::NoiseModel;
use crate::{IsCancelled, MergeError};

/// The darker frame shows the same as the filled base where it is off by at most the first of
/// these fractions, and something else from the second one on. In between are the edges of
/// things, which are up to one photosite apart.
const SAME: f32 = 0.25;
const OTHER: f32 = 0.5;
/// Noise of this many standard deviations is allowed on top.
const NOISE_DEVIATIONS: f32 = 3.0;

/// Past the edge of the darker frame its last blocks repeat, which hides a rim that would stay
/// clipped. They count this little, so that any tile that reaches the frame outweighs them.
const REPEATED: f32 = 0.01;

/// `noise` is that of the darker frame, per site and by the light.
pub(super) fn fill(
    filled: &mut FilledBase,
    darker: &Exposed,
    shifts: &TileShifts,
    noise: &[NoiseModel; 4],
    is_cancelled: IsCancelled,
) -> Result<(), MergeError> {
    let (width, height) = (darker.planes.width(), darker.planes.height());
    // The darker frame, moved to where the filled base is.
    let mut aligned = TileSum::new(width, height)?;
    aligned.add(
        is_cancelled,
        || (),
        |(), at| {
            let is_known = |block: &Option<Block>| block.is_none_or(|block| block.trust >= 1.0);
            if filled.tile(at).iter().all(is_known) {
                return None;
            }
            let light = darker.tile(at, shifts.get(at[0], at[1]));
            Some(light.map(|(light, inside)| {
                let weight = if inside { 1.0 } else { REPEATED };
                (light.map(|light| weight * light), weight)
            }))
        },
    )?;
    let white = darker.white();
    filled.update(|x, y, block| {
        let (sum, weight) = aligned.get(x, y);
        if block.trust >= 1.0 || weight <= 0.0 {
            return block;
        }
        let known = if weight < 0.5 { 0.0 } else { 1.0 };
        let light = sum.map(|sum| sum / weight);
        let part = (1.0 - block.trust) * match_with(&block, light, noise);
        Block {
            light: std::array::from_fn(|site| {
                block.light[site] + part * (light[site] - block.light[site])
            }),
            trust: block.trust + part * known * trust(light, white),
            white: if part > 0.5 { white } else { block.white },
        }
    });
    Ok(())
}

/// Whether `light` can be the block's true light, from 0 to 1: about as bright, or brighter
/// where the block may clip.
fn match_with(block: &Block, light: Light, noise: &[NoiseModel; 4]) -> f32 {
    let worst = (0..4)
        .map(|site| {
            let own = block.light[site].max(f32::MIN_POSITIVE);
            let missing = own - light[site];
            let difference = if block.may_be_clipped(site) {
                missing.max(0.0)
            } else {
                missing.abs()
            };
            (difference - NOISE_DEVIATIONS * noise[site].variance(own).sqrt()) / own
        })
        .fold(0.0, f32::max);
    ((OTHER - worst) / (OTHER - SAME)).clamp(0.0, 1.0)
}
