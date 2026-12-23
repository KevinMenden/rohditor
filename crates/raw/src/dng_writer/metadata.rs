//! The tags that carry a frame's levels, camera, color and capture metadata.

use std::borrow::Cow;

use rawler::formats::tiff::writer::DirectoryWriter;
use rawler::formats::tiff::{Rational, SRational};
use rawler::imgop::xyz::Illuminant;
use rawler::tags::{DngTag, ExifTag, TiffCommonTag};
use rohditor_image::{BayerPattern, Orientation};

use super::{DngWriteError, invalid};
use crate::{CaptureMetadata, ImageRect, LevelPattern, RationalValue, RawFileInfo, RawFrame};

/// Denominator of the fractions written here: finer than the four decimals color matrices are
/// published with, and than an `f32` near 1 resolves.
const DENOMINATOR: u32 = 1_000_000;

/// The frame's levels, with the one white level a DNG mosaic can state.
pub(super) struct Levels<'a> {
    black: &'a LevelPattern,
    whites: &'a [f32],
    white: f32,
}

impl<'a> Levels<'a> {
    pub(super) fn of(info: &'a RawFileInfo, pattern: BayerPattern) -> Result<Self, DngWriteError> {
        let black = &info.black_levels;
        let sites = black.repeat_width * black.repeat_height;
        let whites = info.white_levels.as_slice();
        let whole = |value: f32| (0.0..=f32::from(u16::MAX)).contains(&value);
        if sites == 0
            || black.components_per_pixel != 1
            || black.values.len() != sites
            || !(matches!(whites.len(), 1 | 3) || whites.len() == sites)
            || !black.values.iter().chain(whites).copied().all(whole)
        {
            return Err(invalid(format!(
                "black levels {black:?} and white levels {whites:?} do not describe a mosaic"
            )));
        }
        let levels = Self {
            black,
            whites,
            // A DNG has a whole number here.
            white: whites.iter().copied().fold(0.0, f32::max).round(),
        };
        // The patterns of black levels and colors repeat together within this block.
        for y in 0..2 * black.repeat_height {
            for x in 0..2 * black.repeat_width {
                let (black, white) = levels.at(x, y, pattern);
                if white <= black {
                    return Err(invalid(format!(
                        "white level {white} is not above black level {black}"
                    )));
                }
            }
        }
        Ok(levels)
    }

    /// The black and white level of a photosite, in sensor coordinates.
    fn at(&self, x: usize, y: usize, pattern: BayerPattern) -> (f32, f32) {
        let site =
            (y % self.black.repeat_height) * self.black.repeat_width + x % self.black.repeat_width;
        let white = match self.whites {
            [white] => *white,
            [red, green, blue] => [*red, *green, *blue][pattern.color_at(x, y).channel_index()],
            whites => whites[site],
        };
        (self.black.values[site], white)
    }

    /// The frame's samples with every color on the same white level.
    ///
    /// Some cameras' colors saturate at different values, but a DNG mosaic has one white level.
    /// Those are stretched to the highest one, between black and white, so that they clip together
    /// in every reader. All other frames keep their samples as they are.
    pub(super) fn uniform_samples<'f>(
        &self,
        frame: &'f RawFrame,
        pattern: BayerPattern,
    ) -> Cow<'f, [u16]> {
        #[allow(clippy::float_cmp)] // An exact copy needs exactly this white level.
        if self.whites.iter().all(|white| *white == self.white) {
            return Cow::Borrowed(&frame.mosaic);
        }
        let mut samples = frame.mosaic.to_vec();
        for (y, row) in samples.chunks_exact_mut(frame.row_stride).enumerate() {
            for (x, sample) in row.iter_mut().enumerate() {
                let (black, white) = self.at(x, y, pattern);
                let scale = (self.white - black) / (white - black);
                // The cast saturates at both ends.
                *sample = (black + (f32::from(*sample) - black) * scale).round() as u16;
            }
        }
        Cow::Owned(samples)
    }

    /// `active` is where DNG starts the black level pattern.
    pub(super) fn add_tags(&self, ifd: &mut DirectoryWriter, active: ImageRect) {
        let black = self.black.starting_at(active.x, active.y);
        let (width, height) = (black.repeat_width, black.repeat_height);
        let values = black
            .values
            .iter()
            .map(|value| unsigned_fraction(f64::from(*value), 1_000))
            .collect::<Vec<_>>();
        ifd.add_tag(DngTag::BlackLevelRepeatDim, [height as u16, width as u16]);
        ifd.add_tag(DngTag::BlackLevel, values.as_slice());
        ifd.add_tag(DngTag::WhiteLevel, self.white as u32);
    }
}

/// The camera's names and the orientation.
pub(super) fn add_camera(ifd: &mut DirectoryWriter, info: &RawFileInfo) {
    add_text(ifd, TiffCommonTag::Make.into(), &info.make);
    add_text(ifd, TiffCommonTag::Model.into(), &info.model);
    let unique = format!("{} {}", info.clean_make, info.clean_model);
    add_text(ifd, DngTag::UniqueCameraModel.into(), unique.trim());
    if let Some(orientation) = exif_orientation(info.orientation) {
        ifd.add_tag(TiffCommonTag::Orientation, orientation);
    }
}

/// The as-shot white balance and the color matrices.
pub(super) fn add_color(ifd: &mut DirectoryWriter, info: &RawFileInfo) {
    if let Some(neutral) = as_shot_neutral(info.as_shot_white_balance) {
        ifd.add_tag(DngTag::AsShotNeutral, neutral);
    }
    let slots = [
        (DngTag::CalibrationIlluminant1, DngTag::ColorMatrix1),
        (DngTag::CalibrationIlluminant2, DngTag::ColorMatrix2),
    ];
    for ((illuminant_tag, matrix_tag), (illuminant, matrix)) in
        slots.into_iter().zip(calibrations(info))
    {
        ifd.add_tag(illuminant_tag, u16::from(illuminant));
        let matrix = matrix.map(signed_fraction);
        ifd.add_tag(matrix_tag, matrix.as_slice());
    }
}

pub(super) fn add_baseline_exposure(ifd: &mut DirectoryWriter, info: &RawFileInfo) {
    // Anything beyond this is no exposure, and would not fit the fraction.
    if let Some(stops) = info.baseline_exposure.filter(|stops| stops.abs() < 100.0) {
        ifd.add_tag(DngTag::BaselineExposure, signed_fraction(stops));
    }
}

/// How the photo was taken, as the EXIF directory.
pub(super) fn exif(capture: &CaptureMetadata) -> DirectoryWriter {
    let mut ifd = DirectoryWriter::new();
    ifd.add_tag_undefined(ExifTag::ExifVersion, b"0230".to_vec());
    if let Some(iso) = capture.iso {
        // The classic tag ends at 65535, which it then states; the longer one has the value.
        ifd.add_tag(
            ExifTag::ISOSpeedRatings,
            u16::try_from(iso).unwrap_or(u16::MAX),
        );
        ifd.add_tag(ExifTag::SensitivityType, 2_u16); // Recommended exposure index.
        ifd.add_tag(ExifTag::RecommendedExposureIndex, iso);
    }
    for (tag, value) in [
        (ExifTag::ExposureTime, capture.exposure_time),
        (ExifTag::FNumber, capture.aperture),
        (ExifTag::FocalLength, capture.focal_length),
        (ExifTag::SubjectDistance, capture.focus_distance),
    ] {
        if let Some(RationalValue {
            numerator,
            denominator,
        }) = value
        {
            ifd.add_tag(tag, Rational::new(numerator, denominator));
        }
    }
    for (tag, text) in [
        (ExifTag::DateTimeOriginal, &capture.captured_at),
        (ExifTag::LensMake, &capture.lens_make),
        (ExifTag::LensModel, &capture.lens_model),
    ] {
        if let Some(text) = text {
            add_text(&mut ifd, tag.into(), text);
        }
    }
    ifd
}

fn add_text(ifd: &mut DirectoryWriter, tag: u16, text: &str) {
    if !text.is_empty() {
        ifd.add_untyped_tag(tag, text);
    }
}

/// The camera's response to white, green being 1: the inverse of the white balance gains.
fn as_shot_neutral(gains: [Option<f32>; 4]) -> Option<[Rational; 3]> {
    let [Some(red), Some(green), Some(blue), _] = gains else {
        return None;
    };
    let neutral = [red, green, blue].map(|gain| f64::from(green) / f64::from(gain));
    neutral
        .iter()
        .all(|value| (1e-3..=1e3).contains(value))
        .then(|| neutral.map(|value| unsigned_fraction(value, DENOMINATOR)))
}

/// The at most two calibrations a DNG 1.4 holds: every matrix the frame has, or tungsten and
/// daylight of more than two, or the decoder's fallback matrix, which is one for D65.
fn calibrations(info: &RawFileInfo) -> Vec<(Illuminant, [f32; 9])> {
    let mut matrices = info
        .color_matrices
        .iter()
        .filter_map(|matrix| {
            let values = <[f32; 9]>::try_from(matrix.values.as_slice()).ok()?;
            Some((illuminant(&matrix.illuminant)?, values))
        })
        .collect::<Vec<_>>();
    if matrices.len() > 2 {
        matrices.sort_by_key(|(illuminant, _)| match illuminant {
            Illuminant::A => 0,
            Illuminant::D65 => 1,
            _ => 2,
        });
        matrices.truncate(2);
    }
    if matrices.is_empty() {
        let mut fallback = [0.0; 9];
        for (value, source) in fallback.iter_mut().zip(info.xyz_to_camera.iter().flatten()) {
            *value = *source;
        }
        if fallback.iter().any(|value| *value != 0.0) {
            matrices.push((Illuminant::D65, fallback));
        }
    }
    matrices.retain(|(_, values)| values.iter().all(|value| value.abs() < 1e3));
    matrices
}

/// The illuminant of a [`rohditor_image::CameraColorMatrix`], which has `rawler`'s name for it.
fn illuminant(name: &str) -> Option<Illuminant> {
    (0..=24)
        .filter_map(|code| Illuminant::try_from(code).ok())
        .find(|illuminant| format!("{illuminant:?}") == name)
}

const fn exif_orientation(orientation: Orientation) -> Option<u16> {
    Some(match orientation {
        Orientation::Normal => 1,
        Orientation::HorizontalFlip => 2,
        Orientation::Rotate180 => 3,
        Orientation::VerticalFlip => 4,
        Orientation::Transpose => 5,
        Orientation::Rotate90 => 6,
        Orientation::Transverse => 7,
        Orientation::Rotate270 => 8,
        Orientation::Unknown => return None,
    })
}

fn unsigned_fraction(value: f64, denominator: u32) -> Rational {
    Rational::new((value * f64::from(denominator)).round() as u32, denominator)
}

fn signed_fraction(value: f32) -> SRational {
    let numerator = (f64::from(value) * f64::from(DENOMINATOR)).round();
    SRational::new(numerator as i32, DENOMINATOR as i32)
}
