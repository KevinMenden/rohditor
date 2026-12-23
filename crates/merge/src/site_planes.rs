//! A mosaic read as four images, one per CFA site.

use rohditor_image::BayerPattern;
use rohditor_raw::{ImageRect, PhotometricInterpretation, RawFileInfo, RawFrame};

use crate::MergeError;

/// A sample at least this bright (0 is black, 1 is white) counts as clipped: its value no longer
/// follows the light.
pub(crate) const CLIPPED: f32 = 0.99;

/// The smallest site plane that can be aligned.
const MIN_SIDE: usize = 32;

/// The active area of a frame as four **site planes** of half its width and height. Site 0 is
/// the top left photosite of every 2x2 block, 1 the top right, 2 the bottom left and 3 the bottom right.
pub(crate) struct SitePlanes<'a> {
    mosaic: &'a [u16],
    row_stride: usize,
    /// The part of the sensor the planes cover: the active area with even sides.
    area: ImageRect,
    black: [f32; 4],
    white: [f32; 4],
    /// `1 / (white - black)`.
    scale: [f32; 4],
}

impl<'a> SitePlanes<'a> {
    pub(crate) fn new(frame: &'a RawFrame) -> Result<Self, MergeError> {
        let info = &frame.info;
        let samples = frame.row_stride.checked_mul(info.height);
        if frame.row_stride < info.width || samples != Some(frame.mosaic.len()) {
            return Err(unsupported("its sensor data does not match its size"));
        }
        let pattern = bayer_pattern(info)?;
        let area = even_active_area(info)?;
        let mut black = [0.0; 4];
        let mut white = [0.0; 4];
        for site in 0..4 {
            let (x, y) = (area.x + site % 2, area.y + site / 2);
            (black[site], white[site]) = levels_at(info, pattern, x, y)?;
        }
        Ok(Self {
            mosaic: &frame.mosaic,
            row_stride: frame.row_stride,
            area,
            black,
            white,
            scale: std::array::from_fn(|site| 1.0 / (white[site] - black[site])),
        })
    }

    /// Puts the samples of another frame on the scale of `base`, each frame keeping its own
    /// black. The decoder measures the white level on the samples of some files, so it differs
    /// between frames of one burst although the same light gives the same raw value.
    pub(crate) fn scaled_like(mut self, base: &Self) -> Self {
        self.scale = base.scale;
        self
    }

    /// The normalized value from which a sample of `site` counts as clipped in this frame or in
    /// `base`, on whose scale this frame is: the lower of the two white levels decides, since a
    /// frame without a clipped area does not show where the sensor clips.
    pub(crate) fn clipping_with(&self, base: &Self, site: usize) -> f32 {
        CLIPPED * (self.raw_range(site) * base.scale[site]).min(1.0)
    }

    /// The normalized value at which the first site clips, 1 or lower, on the scale of `base` as
    /// for [`Self::clipping_with`].
    pub(crate) fn white_on_scale_of(&self, base: &Self) -> f32 {
        (0..4)
            .map(|site| self.clipping_with(base, site) / CLIPPED)
            .fold(1.0, f32::min)
    }

    pub(crate) const fn width(&self) -> usize {
        self.area.width / 2
    }

    pub(crate) const fn height(&self) -> usize {
        self.area.height / 2
    }

    pub(crate) const fn area(&self) -> ImageRect {
        self.area
    }

    /// The brightest white level.
    pub(crate) fn highest_white(&self) -> f32 {
        self.white.into_iter().fold(0.0, f32::max)
    }

    /// The raw difference that is a difference of 1 between normalized samples of `site`.
    pub(crate) fn raw_range(&self, site: usize) -> f32 {
        self.white[site] - self.black[site]
    }

    /// A raw sample of `site` with black at 0 and white at 1.
    pub(crate) fn normalize(&self, site: usize, sample: u16) -> f32 {
        (f32::from(sample) - self.black[site]) * self.scale[site]
    }

    /// The `width` samples from `x` in row `y` of a site plane, normalized.
    pub(crate) fn row(
        &self,
        site: usize,
        x: usize,
        y: usize,
        width: usize,
    ) -> impl Iterator<Item = f32> + '_ {
        let start =
            (self.area.y + 2 * y + site / 2) * self.row_stride + self.area.x + 2 * x + site % 2;
        self.mosaic[start..]
            .iter()
            .step_by(2)
            .take(width)
            .map(move |&sample| self.normalize(site, sample))
    }
}

/// Whether a normalized sample is clipped.
pub(crate) fn is_clipped(normalized: f32) -> bool {
    normalized >= CLIPPED
}

/// Checks that a photo is a Bayer mosaic, which its metadata alone tells.
///
/// # Errors
/// [`MergeError::Unsupported`] when it is not.
pub fn check_supported(info: &RawFileInfo) -> Result<(), MergeError> {
    bayer_pattern(info).map(drop)
}

pub(crate) fn bayer_pattern(info: &RawFileInfo) -> Result<BayerPattern, MergeError> {
    match &info.photometric_interpretation {
        PhotometricInterpretation::Cfa { pattern } if info.components_per_pixel == 1 => {
            BayerPattern::parse(&pattern.name, pattern.width, pattern.height)
                .map_err(|error| unsupported(&error.to_string()))
        }
        _ => Err(unsupported("only 2x2 Bayer mosaics can be merged")),
    }
}

/// The active area without a last odd row or column.
fn even_active_area(info: &RawFileInfo) -> Result<ImageRect, MergeError> {
    let full = ImageRect {
        x: 0,
        y: 0,
        width: info.width,
        height: info.height,
    };
    let area = info.active_area.unwrap_or(full);
    let fits = |start: usize, length: usize, limit: usize| {
        start.checked_add(length).is_some_and(|end| end <= limit)
    };
    if !fits(area.x, area.width, info.width) || !fits(area.y, area.height, info.height) {
        return Err(unsupported("its active area lies outside the sensor"));
    }
    if area.width / 2 < MIN_SIDE || area.height / 2 < MIN_SIDE {
        return Err(unsupported("it is too small to align"));
    }
    Ok(ImageRect {
        width: area.width / 2 * 2,
        height: area.height / 2 * 2,
        ..area
    })
}

/// The black and white level at a sensor position.
fn levels_at(
    info: &RawFileInfo,
    pattern: BayerPattern,
    x: usize,
    y: usize,
) -> Result<(f32, f32), MergeError> {
    let levels = &info.black_levels;
    // A longer repeat would give one site several levels.
    if !matches!(levels.repeat_width, 1 | 2)
        || !matches!(levels.repeat_height, 1 | 2)
        || levels.values.len() != levels.repeat_width * levels.repeat_height
    {
        return Err(unsupported("its black levels do not follow the mosaic"));
    }
    let index = y % levels.repeat_height * levels.repeat_width + x % levels.repeat_width;
    let black = levels.values[index];
    let white = match info.white_levels[..] {
        [white] => Some(white),
        [red, green, blue] => Some([red, green, blue][pattern.color_at(x, y).channel_index()]),
        ref values => values.get(index).copied(),
    };
    match white {
        Some(white) if black.is_finite() && white.is_finite() && white > black => {
            Ok((black, white))
        }
        _ => Err(unsupported("its black and white levels are unusable")),
    }
}

fn unsupported(reason: &str) -> MergeError {
    MergeError::Unsupported {
        reason: reason.to_owned(),
    }
}

#[cfg(test)]
mod tests {
    use rohditor_raw::LevelPattern;

    use super::*;
    use crate::test_support::Scene;

    #[test]
    fn sites_follow_an_odd_active_area_and_its_levels() {
        let mut frame = Scene::default().frame(71, 70);
        frame.info.active_area = Some(ImageRect {
            x: 1,
            y: 0,
            width: 69,
            height: 70,
        });
        frame.info.black_levels = LevelPattern {
            values: vec![100.0, 200.0, 300.0, 400.0],
            repeat_width: 2,
            repeat_height: 2,
            components_per_pixel: 1,
        };
        frame.info.white_levels = vec![1100.0, 2200.0, 3300.0];
        let planes = SitePlanes::new(&frame).unwrap();

        assert_eq!((planes.width(), planes.height()), (34, 35));
        // RGGB from the sensor's corner, so the area starts on a green site.
        assert_eq!(planes.black, [200.0, 100.0, 400.0, 300.0]);
        assert_eq!(planes.white, [2200.0, 1100.0, 3300.0, 2200.0]);
        let sample = f32::from(frame.mosaic[(2 * 5 + 1) * frame.row_stride + 1 + 2 * 3]);
        let row: Vec<f32> = planes.row(2, 3, 5, 4).collect();
        assert_eq!(row.len(), 4);
        assert!((row[0] - (sample - 400.0) / 2900.0).abs() < 1e-6);
    }

    #[test]
    fn frames_without_a_usable_mosaic_are_refused() {
        let refusal = |change: &dyn Fn(&mut RawFrame)| {
            let mut frame = Scene::default().frame(80, 80);
            change(&mut frame);
            SitePlanes::new(&frame).map(|_| ()).unwrap_err().to_string()
        };
        assert!(
            refusal(&|frame| {
                frame.info.photometric_interpretation = PhotometricInterpretation::LinearRaw;
            })
            .contains("Bayer")
        );
        assert!(refusal(&|frame| frame.info.white_levels = vec![10.0]).contains("levels"));
        assert!(refusal(&|frame| frame.row_stride += 1).contains("size"));
        assert!(
            refusal(&|frame| frame.info.active_area.as_mut().unwrap().x = usize::MAX)
                .contains("outside")
        );
        assert!(
            refusal(&|frame| frame.info.active_area.as_mut().unwrap().width = 40).contains("small")
        );
    }
}
