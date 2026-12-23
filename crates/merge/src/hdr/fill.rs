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
/// A sample near white did clip where the darker frame shows it brighter by the second of these
/// fractions, and did not up to the first one. Not every sensor clips at its white level.
const NOT_CLIPPED: f32 = 0.05;
const HAS_CLIPPED: f32 = 0.15;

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
        let own = block.trust * (1.0 - clipping_shown_by(&block, light, noise));
        let part = (1.0 - own) * match_with(&block, light, noise);
        Block {
            light: std::array::from_fn(|site| {
                block.light[site] + part * (light[site] - block.light[site])
            }),
            trust: (1.0 - part) * own + part * known * trust(light, white),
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

/// How far `light` shows that a sample of the block clipped below white, from 0 to 1.
fn clipping_shown_by(block: &Block, light: Light, noise: &[NoiseModel; 4]) -> f32 {
    let brightest = (0..4)
        .filter(|site| block.may_be_clipped(*site))
        .map(|site| {
            let own = block.light[site];
            let allowed = NOISE_DEVIATIONS * noise[site].variance(own).sqrt();
            (light[site] - own - allowed) / own
        })
        .fold(0.0, f32::max);
    ((brightest - NOT_CLIPPED) / (HAS_CLIPPED - NOT_CLIPPED)).clamp(0.0, 1.0)
}
