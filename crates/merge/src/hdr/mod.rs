//! Merges a **bracket**: photos of one scene with different exposures.
//!
//! Every frame is brought to one scale, the light it recorded, where 1 is what clips in the base
//! ([`light`]). The **filled base** starts as the base, whose moment it shows. A frame is
//! added in these steps:
//!
//! 1. It is aligned to the base on the light that both can record.
//! 2. How much brighter it is than the base is measured on the samples ([`exposure_match`]),
//!    starting from the exposure in the metadata.
//! 3. Its difference from the filled base is averaged in, weighted by the noise of both
//!    ([`combine`]), where both show the same.
//! 4. A darker frame then replaces what clips in the filled base ([`fill`]).
//!
//! Where all four samples of a 2x2 block are not to be trusted together, none is, so that colors
//! do not change from one frame to the next.

mod combine;
mod exposure_match;
mod fill;
mod light;
mod tile_sum;

use rayon::prelude::*;
use rohditor_image::{BayerPattern, allocate_zeroed_u16, baseline_gain};
use rohditor_raw::RawFrame;

use crate::align::{TileShifts, find_movement, find_shifts};
use crate::compatibility::exposure_ratio;
use crate::noise::BurstNoise;
use crate::pyramid::Pyramid;
use crate::site_planes::{SitePlanes, bayer_pattern};
use crate::{IsCancelled, MergeError, Mismatch, check_bracket, checkpoint};
use light::{Block, Exposed, FilledBase, Light};
use tile_sum::TileSum;

/// Frames are aligned on light up to this fraction of what the brighter one can record.
const ALIGNED_WHITE: f32 = 0.9;
/// A frame that is further off the brightness its exposure gives does not belong to the bracket.
const MAX_BRIGHTNESS_ERROR_STOPS: f32 = 1.0;
/// Only a frame darker than this, relative to the base, can show more of what clips.
const DARKER: f32 = 0.93;

/// The levels of the merged frame.
const BLACK: f32 = 1024.0;
const WHITE: f32 = 65_535.0;

/// Merges a bracket into one frame that shows the highlights of its darkest and the shadows of
/// its brightest one. See the module's documentation.
///
/// Besides the base's own samples it holds three `f32` per photosite, and less than half of one for the
/// base's pyramid. [`Self::add`] needs up to two more while it runs.
pub struct HdrMerge {
    base: RawFrame,
    pyramid: Pyramid,
    noise: BurstNoise,
    filled: FilledBase,
    differences: TileSum,
    /// The brightest light that any frame can record.
    white: f32,
}

impl HdrMerge {
    /// Starts a merge that shows the moment of `base`.
    ///
    /// # Errors
    /// [`MergeError::Unsupported`] when `base` is not a Bayer mosaic.
    pub fn new(base: RawFrame, is_cancelled: IsCancelled) -> Result<Self, MergeError> {
        let planes = SitePlanes::new(&base)?;
        let pyramid = Pyramid::with_ceiling(&planes, 1.0, ALIGNED_WHITE, is_cancelled)?;
        let noise = BurstNoise::measure(&planes, &pyramid.levels()[0], is_cancelled)?;
        let filled = FilledBase::new(&planes)?;
        let differences = TileSum::new(planes.width(), planes.height())?;
        Ok(Self {
            base,
            pyramid,
            noise,
            filled,
            differences,
            white: 1.0,
        })
    }

    /// Aligns `frame` to the base and merges it. The result is best when frames darker than the
    /// base come with the brightest of them first.
    ///
    /// # Errors
    /// [`MergeError::Mismatch`] when it does not belong to the base; the merge can go on without
    /// it. After [`MergeError::Cancelled`] the merge is incomplete and must be dropped.
    pub fn add(&mut self, frame: &RawFrame, is_cancelled: IsCancelled) -> Result<(), MergeError> {
        check_bracket(&self.base.info, &frame.info)?;
        let base = SitePlanes::new(&self.base)?;
        let planes = SitePlanes::new(frame)?.scaled_like(&base);
        let iso = |frame: &RawFrame| frame.info.capture.iso.unwrap_or(1) as f32;
        let iso = iso(frame) / iso(&self.base);
        let stated = exposure_ratio(&self.base.info.capture, &frame.info.capture)? as f32;
        // A base that clips nearly everywhere does not show its noise, but the other frames do.
        let previous = self.noise.clone();
        self.noise.complete(&planes, iso, is_cancelled)?;
        let (exposure, shifts) = self
            .align(&base, &planes, stated, iso, is_cancelled)
            // A frame that is refused leaves nothing behind.
            .inspect_err(|_| self.noise = previous)?;
        let exposed = Exposed {
            planes: &planes,
            exposure,
            clipping: planes.white_on_scale_of(&base),
        };
        let noise = self.noise.sites.map(|noise| noise.exposed(exposure, iso));
        let addition = combine::Addition {
            frame: &exposed,
            shifts: &shifts,
            base_noise: &self.noise.sites,
            noise: &noise,
        };
        combine::add(&mut self.differences, &self.filled, &addition, is_cancelled)?;
        if exposure < DARKER {
            fill::fill(&mut self.filled, &exposed, &shifts, &noise, is_cancelled)?;
            self.white = self.white.max(exposed.white());
        }
        Ok(())
    }

    /// How many times brighter than the base the frame with `planes` is, and where its tiles are.
    /// `stated` is how much brighter its metadata says it is.
    fn align(
        &self,
        base: &SitePlanes,
        planes: &SitePlanes,
        stated: f32,
        iso: f32,
        is_cancelled: IsCancelled,
    ) -> Result<(f32, TileShifts), MergeError> {
        // What clips in a brighter frame has to be cut off in the base too.
        let ceiling = ALIGNED_WHITE * (planes.white_on_scale_of(base) / stated).min(1.0);
        let cut;
        let own = if stated > 1.0 {
            cut = Pyramid::with_ceiling(base, 1.0, ceiling, is_cancelled)?;
            &cut
        } else {
            &self.pyramid
        };
        let pyramid =
            |exposure: f32| Pyramid::with_ceiling(planes, 1.0 / exposure, ceiling, is_cancelled);
        let brightness = &self.noise.brightness;
        let noise = brightness.mean(&brightness.exposed(stated, iso));
        let other = pyramid(stated)?;
        let movement = find_movement(own, &other, &noise, is_cancelled)?;
        let Some(measured) = exposure_match::measure_ratio(base, planes, movement) else {
            let shifts = find_shifts(own, &other, movement, &noise, is_cancelled)?;
            return Ok((stated, shifts));
        };
        let stops = (measured / stated).log2();
        if stops.abs() > MAX_BRIGHTNESS_ERROR_STOPS {
            let stops = f64::from(stops.abs());
            return Err(Mismatch::Brightness { stops }.into());
        }
        drop(other);
        let shifts = find_shifts(own, &pyramid(measured)?, movement, &noise, is_cancelled)?;
        Ok((measured, shifts))
    }

    /// The merged frame. It has the metadata of the base, uses the whole 16 bits, and clips where
    /// the darkest frame does. Its `baseline_exposure` says by how much that leaves it darker than
    /// the base.
    ///
    /// # Errors
    /// [`MergeError::Cancelled`], or [`MergeError::Image`] when there is not enough memory.
    pub fn finish(self, is_cancelled: IsCancelled) -> Result<RawFrame, MergeError> {
        let planes = SitePlanes::new(&self.base)?;
        let neutral = neutral_light(&self.base, &planes)?;
        let stride = self.base.row_stride;
        let mut mosaic = allocate_zeroed_u16(self.base.mosaic.len())?;
        let area = planes.area();
        // Float to integer conversion saturates at 0 and 65535.
        let sample = |light: f32| (BLACK + light / self.white * (WHITE - BLACK)).round() as u16;
        mosaic
            .par_chunks_mut(stride)
            .zip(self.base.mosaic.par_chunks(stride))
            .enumerate()
            .filter(|_| !is_cancelled())
            .for_each(|(y, (merged, base))| {
                let site = |x: usize| (y + area.y) % 2 * 2 + (x + area.x) % 2;
                for (x, (merged, base)) in merged.iter_mut().zip(base).enumerate() {
                    *merged = sample(planes.normalize(site(x), *base));
                }
                // Outside the active area the base is all there is.
                let Some(y) = y.checked_sub(area.y).filter(|y| *y < area.height) else {
                    return;
                };
                let columns = area.x..area.x + area.width;
                for (x, pair) in merged[columns]
                    .as_chunks_mut::<2>()
                    .0
                    .iter_mut()
                    .enumerate()
                {
                    let light = self.light(x, y / 2, neutral);
                    for (side, merged) in pair.iter_mut().enumerate() {
                        *merged = sample(light[y % 2 * 2 + side]);
                    }
                }
            });
        checkpoint(is_cancelled)?;

        let mut info = self.base.info.clone();
        info.black_levels.values = vec![BLACK];
        info.black_levels.repeat_width = 1;
        info.black_levels.repeat_height = 1;
        info.white_levels = vec![WHITE];
        info.source_bits_per_sample = Some(16);
        info.decoded_bits_per_sample = 16;
        info.baseline_exposure = Some((baseline_gain(info.baseline_exposure) * self.white).log2());
        Ok(RawFrame {
            info,
            row_stride: stride,
            mosaic: mosaic.into(),
        })
    }

    /// The merged light of a block.
    fn light(&self, x: usize, y: usize, neutral: Light) -> Light {
        let block = self.filled.block(x, y);
        let (sum, weight) = self.differences.get(x, y);
        let known = without_cast(&block, neutral);
        std::array::from_fn(|site| known[site] + sum[site] / (1.0 + weight))
    }
}

/// The light of a block, in which samples that are still clipped were raised to make it white.
/// All colors clip at the same value, which is a color cast once white is far above it.
fn without_cast(block: &Block, neutral: Light) -> Light {
    if block.trust >= 1.0 {
        return block.light;
    }
    let white = (0..4)
        .map(|site| block.light[site] / neutral[site])
        .fold(0.0, f32::max);
    std::array::from_fn(|site| {
        if block.is_clipped(site) {
            white * neutral[site]
        } else {
            block.light[site]
        }
    })
}

/// The light that white has on each site, by the as-shot white balance; green is 1.
fn neutral_light(frame: &RawFrame, planes: &SitePlanes) -> Result<Light, MergeError> {
    let pattern: BayerPattern = bayer_pattern(&frame.info)?;
    let area = planes.area();
    let gains = frame.info.as_shot_white_balance;
    Ok(std::array::from_fn(|site| {
        let color = pattern.color_at(area.x + site % 2, area.y + site / 2);
        match (gains[1], gains[color.channel_index()]) {
            (Some(green), Some(gain)) if green > 0.0 && gain > 0.0 => green / gain,
            _ => 1.0,
        }
    }))
}

#[cfg(test)]
mod tests;
