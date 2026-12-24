//! Brightness images of a frame at falling sizes, on which it is aligned.

use rayon::prelude::*;
use rohditor_image::{allocate_zeroed_f32, allocate_zeroed_u8};

use crate::site_planes::SitePlanes;
use crate::{IsCancelled, MergeError, checkpoint};

/// Levels are halved until the long side is at most this.
const COARSEST_LONG_SIDE: usize = 256;
/// No level gets smaller than this, so that tiles still fit.
const MIN_SIDE: usize = 32;

/// The stored share of a pixel none of whose photosites was cut off.
pub(crate) const WHOLE: u8 = 252;

/// A single-channel image without padding between its rows.
pub(crate) struct Image {
    width: usize,
    height: usize,
    data: Vec<f32>,
    /// The share of the photosites in each pixel that were not cut off at the ceiling, of
    /// [`WHOLE`].
    /// `None` when there is no ceiling.
    recorded: Option<Vec<u8>>,
}

impl Image {
    pub(crate) const fn width(&self) -> usize {
        self.width
    }

    pub(crate) const fn height(&self) -> usize {
        self.height
    }

    pub(crate) fn data(&self) -> &[f32] {
        &self.data
    }

    /// The shares of the photosites in `count` pixels from (`x`, `y`) on that were not cut off at
    /// the ceiling, of [`WHOLE`]. The others show no noise. `None` when there is no ceiling.
    pub(crate) fn recorded(&self, [x, y]: [usize; 2], count: usize) -> Option<&[u8]> {
        let recorded = self.recorded.as_ref()?;
        Some(&recorded[y * self.width + x..][..count])
    }

    pub(crate) fn row(&self, y: usize) -> &[f32] {
        &self.data[y * self.width..][..self.width]
    }
}

/// The mean of the four sites of every 2x2 block at level 0, the size of a site plane, and half
/// the size at each further level.
pub(crate) struct Pyramid {
    levels: Vec<Image>,
}

impl Pyramid {
    pub(crate) fn new(planes: &SitePlanes, is_cancelled: IsCancelled) -> Result<Self, MergeError> {
        Self::with_ceiling(planes, 1.0, f32::INFINITY, is_cancelled)
    }

    /// Of the samples times `gain`, none brighter than `ceiling`. Frames of different exposures
    /// look alike this way: the gain brings them to the same scale, and what clips in one of them
    /// is cut off in both.
    pub(crate) fn with_ceiling(
        planes: &SitePlanes,
        gain: f32,
        ceiling: f32,
        is_cancelled: IsCancelled,
    ) -> Result<Self, MergeError> {
        let mut levels = vec![brightness(planes, gain, ceiling)?];
        loop {
            checkpoint(is_cancelled)?;
            let last = &levels[levels.len() - 1];
            let (width, height) = (last.width() / 2, last.height() / 2);
            if last.width().max(last.height()) <= COARSEST_LONG_SIDE || width.min(height) < MIN_SIDE
            {
                return Ok(Self { levels });
            }
            let half = halved(last)?;
            levels.push(half);
        }
    }

    /// Finest first.
    pub(crate) fn levels(&self) -> &[Image] {
        &self.levels
    }
}

fn brightness(planes: &SitePlanes, gain: f32, ceiling: f32) -> Result<Image, MergeError> {
    let width = planes.width();
    let mut data = allocate_zeroed_f32(width * planes.height())?;
    data.par_chunks_mut(width).enumerate().for_each(|(y, row)| {
        for site in 0..4 {
            for (sum, sample) in row.iter_mut().zip(planes.row(site, 0, y, width)) {
                *sum += 0.25 * (gain * sample).min(ceiling);
            }
        }
    });
    Ok(Image {
        width,
        height: planes.height(),
        data,
        recorded: (ceiling.is_finite().then(|| recorded(planes, gain, ceiling))).transpose()?,
    })
}

/// [`Image::recorded`] of the brightness image.
fn recorded(planes: &SitePlanes, gain: f32, ceiling: f32) -> Result<Vec<u8>, MergeError> {
    let width = planes.width();
    let mut shares = allocate_zeroed_u8(width * planes.height())?;
    (shares.par_chunks_mut(width).enumerate()).for_each(|(y, row)| {
        for site in 0..4 {
            for (share, sample) in row.iter_mut().zip(planes.row(site, 0, y, width)) {
                if gain * sample < ceiling {
                    *share += WHOLE / 4;
                }
            }
        }
    });
    Ok(shares)
}

fn halved(image: &Image) -> Result<Image, MergeError> {
    let (width, height) = (image.width() / 2, image.height() / 2);
    let mut data = allocate_zeroed_f32(width * height)?;
    data.par_chunks_mut(width).enumerate().for_each(|(y, row)| {
        let source = &image.data()[2 * y * image.width()..];
        let (upper, lower) = source.split_at(image.width());
        let pairs = upper
            .as_chunks::<2>()
            .0
            .iter()
            .zip(lower.as_chunks::<2>().0);
        for (mean, (upper, lower)) in row.iter_mut().zip(pairs) {
            *mean = 0.25 * (upper[0] + upper[1] + lower[0] + lower[1]);
        }
    });
    Ok(Image {
        width,
        height,
        data,
        recorded: (image.recorded.as_ref())
            .map(|recorded| halved_shares(recorded, image.width(), [width, height]))
            .transpose()?,
    })
}

/// [`Image::recorded`] of half the size, from that of an image `source_width` wide.
fn halved_shares(
    source: &[u8],
    source_width: usize,
    [width, height]: [usize; 2],
) -> Result<Vec<u8>, MergeError> {
    let mut shares = allocate_zeroed_u8(width * height)?;
    (shares.par_chunks_mut(width).enumerate()).for_each(|(y, row)| {
        let (upper, lower) = source[2 * y * source_width..].split_at(source_width);
        let pairs = (upper.as_chunks::<2>().0.iter()).zip(lower.as_chunks::<2>().0);
        for (share, (upper, lower)) in row.iter_mut().zip(pairs) {
            let sum: u16 = upper
                .iter()
                .chain(lower)
                .map(|share| u16::from(*share))
                .sum();
            *share = (sum / 4) as u8;
        }
    });
    Ok(shares)
}
