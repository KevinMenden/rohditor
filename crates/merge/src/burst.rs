//! The merge of a burst, one frame at a time.

use std::num::NonZeroU16;

use rayon::prelude::*;
use rohditor_image::allocate_zeroed_u16;
use rohditor_raw::RawFrame;

use crate::align::align;
use crate::combine::{Comparison, DifferenceSum};
use crate::noise::BurstNoise;
use crate::pyramid::Pyramid;
use crate::site_planes::{SitePlanes, is_clipped};
use crate::{IsCancelled, MergeError, check_compatible, checkpoint};

/// How readily frames are averaged, from 0 to 1. A higher value leaves less noise, and lets
/// more of what moved shine through.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct MergeStrength(f32);

impl MergeStrength {
    /// `value` limited to 0..=1; the default for a value that is not a number.
    #[must_use]
    pub fn new(value: f32) -> Self {
        if value.is_nan() {
            Self::default()
        } else {
            Self(value.clamp(0.0, 1.0))
        }
    }

    /// The factor on the noise variance: 8 in the middle, as in the HDR+ paper, 1 at the lowest
    /// strength and 64 at the highest.
    fn variance_factor(self) -> f32 {
        64.0_f32.powf(self.0)
    }
}

impl Default for MergeStrength {
    fn default() -> Self {
        Self(0.5)
    }
}

/// Merges frames of the same scene and exposure into one with less noise. See the crate
/// documentation.
///
/// Besides the base's own samples it holds one `f32` per photosite, and a third of one for
/// the base's pyramid. [`Self::add`] needs another third while it runs.
pub struct BurstMerge {
    base: RawFrame,
    pyramid: Pyramid,
    noise: BurstNoise,
    strength: MergeStrength,
    differences: DifferenceSum,
    /// Frames merged so far, the base included.
    frames: u16,
}

impl BurstMerge {
    /// Starts a merge that shows the moment of `base`.
    ///
    /// # Errors
    /// [`MergeError::Unsupported`] when `base` is not a Bayer mosaic.
    pub fn new(
        base: RawFrame,
        strength: MergeStrength,
        is_cancelled: IsCancelled,
    ) -> Result<Self, MergeError> {
        let planes = SitePlanes::new(&base)?;
        let pyramid = Pyramid::new(&planes, is_cancelled)?;
        let noise = BurstNoise::measure(&planes, &pyramid.levels()[0], is_cancelled)?;
        let differences = DifferenceSum::new(planes.width(), planes.height())?;
        Ok(Self {
            base,
            pyramid,
            noise,
            strength,
            differences,
            frames: 1,
        })
    }

    /// Aligns `frame` to the base and merges it.
    ///
    /// # Errors
    /// [`MergeError::Mismatch`] when it does not belong to the base; the merge can go on without
    /// it. After [`MergeError::Cancelled`] the merge is incomplete and must be dropped.
    pub fn add(&mut self, frame: &RawFrame, is_cancelled: IsCancelled) -> Result<(), MergeError> {
        check_compatible(&self.base.info, &frame.info)?;
        let base = SitePlanes::new(&self.base)?;
        let other = SitePlanes::new(frame)?.scaled_like(&base);
        let shifts = {
            let pyramid = Pyramid::new(&other, is_cancelled)?;
            align(
                &self.pyramid,
                &pyramid,
                &self.noise.brightness,
                is_cancelled,
            )?
        };
        let comparison = Comparison {
            base: &base,
            other: &other,
            shifts: &shifts,
            noise: &self.noise,
            strength: self.strength.variance_factor(),
        };
        self.differences.add(&comparison, is_cancelled)?;
        self.frames = self.frames.saturating_add(1);
        Ok(())
    }

    /// The merged frame. It has the metadata of the base, and its samples and levels multiplied
    /// by the largest whole number that fits 16 bits, so that the finer steps between them are
    /// kept. Clipped samples of the base stay as they are.
    ///
    /// # Errors
    /// [`MergeError::Cancelled`], or [`MergeError::Image`] when there is not enough memory.
    pub fn finish(self, is_cancelled: IsCancelled) -> Result<RawFrame, MergeError> {
        let planes = SitePlanes::new(&self.base)?;
        let stride = self.base.row_stride;
        let factor = whole_factor(&self.base, &planes);
        let mut mosaic = allocate_zeroed_u16(self.base.mosaic.len())?;
        let area = planes.area();
        mosaic
            .par_chunks_mut(stride)
            .zip(self.base.mosaic.par_chunks(stride))
            .enumerate()
            .filter(|_| !is_cancelled())
            .for_each(|(y, (merged, base))| {
                for (merged, base) in merged.iter_mut().zip(base) {
                    *merged = base * factor;
                }
                // Outside the active area the base is all there is.
                let Some(y) = y.checked_sub(area.y).filter(|y| *y < area.height) else {
                    return;
                };
                let columns = area.x..area.x + area.width;
                let samples = merged[columns.clone()].iter_mut().zip(&base[columns]);
                let differences = self.differences.row(y);
                for (x, ((merged, base), sum)) in samples.zip(differences).enumerate() {
                    let site = y % 2 * 2 + x % 2;
                    if !is_clipped(planes.normalize(site, *base)) {
                        let mean = sum / f32::from(self.frames) * planes.raw_range(site);
                        let value = (f32::from(*base) + mean) * f32::from(factor);
                        // Float to integer conversion saturates at 0 and 65535.
                        *merged = value.round() as u16;
                    }
                }
            });
        checkpoint(is_cancelled)?;

        let mut info = self.base.info.clone();
        for level in info
            .black_levels
            .values
            .iter_mut()
            .chain(&mut info.white_levels)
        {
            *level *= f32::from(factor);
        }
        info.source_bits_per_sample = Some(16);
        info.decoded_bits_per_sample = 16;
        Ok(RawFrame {
            info,
            row_stride: stride,
            mosaic: mosaic.into(),
        })
    }
}

/// The largest whole number that keeps every sample and level of `frame` within 16 bits.
fn whole_factor(frame: &RawFrame, planes: &SitePlanes) -> u16 {
    let highest_sample = frame.mosaic.par_iter().copied().max().unwrap_or(0);
    // A level above 65535 saturates, and the factor is then 1.
    let highest = highest_sample.max(planes.highest_white().ceil() as u16);
    NonZeroU16::new(highest).map_or(1, |highest| u16::MAX / highest)
}
