//! Panasonic RW2 facts and corrections that `rawler` does not provide, found
//! by the format qualification (`crates/raw/QUALIFICATION.md`):
//!
//! - The data of RAW formats up to 4 (most bodies until about 2020) sits 15
//!   codes above the black level the file states.
//! - `rawler` misreads a few thousand photosites per photo of those formats,
//!   and leaves the camera's dead photosites at 0 (see [`packed`]).
//! - At the extended low ISOs the sensor saturates well below the top of its
//!   range; the file states up to where its data is linear.
//! - Many bodies (from before about 2014 and after 2020) name the lens only in the
//!   maker notes of the embedded JPEG.

mod maker_notes;
mod packed;

use rawler::cfa::CFA;
use rawler::decoders::rw2::PanasonicTag;
use rawler::formats::tiff::IFD;
use rawler::formats::tiff::reader::{GenericTiffReader, TiffReader as _};
use rawler::rawsource::RawSource;
use rawler::tags::TiffCommonTag;

pub(crate) use packed::PackedDataError;

use crate::ImageRect;

/// The first of the three tags (red, green, blue) up to which the sensor
/// data is linear.
const LINEARITY_LIMIT_RED: u16 = 0x000e;
/// The last RAW format packed as [`packed`] reads it, with its black level
/// offset. Later formats state their true black level.
const LAST_PACKED_FORMAT: u16 = 4;
/// How far the data's black lies above the stated one up to that format.
const PACKED_BLACK_OFFSET: f32 = 15.0;

/// The tags of an RW2 file that its corrections need.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Rw2Tags {
    raw_format: u16,
    pub(crate) bits_per_sample: Option<usize>,
    /// The stated red, green and blue black levels.
    black_levels: Option<[u16; 3]>,
    linearity_limit: Option<u16>,
    /// Where the sensor data starts, when the file uses the Panasonic tag for
    /// it. Files with only the TIFF tag store unpacked samples.
    data_offset: Option<usize>,
}

impl Rw2Tags {
    /// `None` when the file has no readable TIFF structure.
    pub(crate) fn read(source: &RawSource) -> Option<Self> {
        let tiff = GenericTiffReader::new_with_buffer(source.buf(), 0, 0, None).ok()?;
        let ifd = tiff.root_ifd();
        let black_levels = [
            PanasonicTag::BlackLevelRed,
            PanasonicTag::BlackLevelGreen,
            PanasonicTag::BlackLevelBlue,
        ]
        .map(|tag| short(ifd, tag.into()));
        Some(Self {
            raw_format: short(ifd, PanasonicTag::RawFormat.into()).unwrap_or(0),
            bits_per_sample: short(ifd, PanasonicTag::BitsPerSample.into()).map(usize::from),
            black_levels: match black_levels {
                [Some(red), Some(green), Some(blue)] => Some([red, green, blue]),
                _ => None,
            },
            linearity_limit: short(ifd, LINEARITY_LIMIT_RED),
            data_offset: ifd
                .get_entry(TiffCommonTag::PanaOffsets)
                .map(|entry| entry.force_usize(0)),
        })
    }

    /// The true black levels of the 2x2 pattern `cfa`, when the file states
    /// any.
    pub(crate) fn black_levels(&self, cfa: &CFA) -> Option<Vec<f32>> {
        let stated = self.black_levels?;
        let offset = if self.raw_format <= LAST_PACKED_FORMAT {
            PACKED_BLACK_OFFSET
        } else {
            0.0
        };
        let sites = [(0, 0), (0, 1), (1, 0), (1, 1)];
        sites
            .into_iter()
            .map(|(row, column)| stated.get(cfa.color_at(row, column)))
            .map(|level| level.map(|level| f32::from(*level) + offset))
            .collect()
    }

    /// The white levels, given the `nominal` ones and a measurement of the data
    /// that takes the lowest white level to consider.
    ///
    /// At the extended low ISOs the file states a linearity limit below the
    /// nominal white, and the sensor saturates somewhere between the two. Data
    /// beyond the limit shows where. Without any, nothing is clipped, and the
    /// nominal white keeps the brightness in step with the other ISOs.
    pub(crate) fn white_levels(
        &self,
        nominal: &[f32],
        measure: impl Fn(&[f32]) -> Vec<f32>,
    ) -> Vec<f32> {
        let white = nominal.iter().copied().fold(0.0, f32::max);
        let limit = self.linearity_limit.map(f32::from);
        limit
            .filter(|limit| *limit > 0.0 && *limit < white)
            .map(|limit| (limit, measure(&[limit])))
            .filter(|(limit, measured)| measured.iter().any(|level| level > limit))
            .map_or_else(|| nominal.to_vec(), |(_, measured)| measured)
    }

    /// The sensor data of a packed file with its dead photosites filled, or
    /// `None` when `rawler` reads this file's format correctly.
    ///
    /// # Errors
    ///
    /// Fails when the file ends before its sensor data does.
    pub(crate) fn packed_mosaic(
        &self,
        source: &RawSource,
        width: usize,
        height: usize,
        active_area: Option<ImageRect>,
    ) -> Result<Option<Vec<u16>>, PackedDataError> {
        let Some(offset) = self.data_offset else {
            return Ok(None);
        };
        if !matches!(self.raw_format, 3 | LAST_PACKED_FORMAT)
            || !width.is_multiple_of(packed::GROUP_SITES)
        {
            return Ok(None);
        }
        let data = source.buf().get(offset..).unwrap_or_default();
        let mut mosaic = packed::decode(data, width * height)?;
        let whole = ImageRect {
            x: 0,
            y: 0,
            width,
            height,
        };
        packed::fill_dead_sites(&mut mosaic, width, active_area.unwrap_or(whole));
        Ok(Some(mosaic))
    }
}

/// The lens name from the maker notes of the embedded JPEG.
pub(crate) fn lens_model(source: &RawSource) -> Option<String> {
    let tiff = GenericTiffReader::new_with_buffer(source.buf(), 0, 0, None).ok()?;
    let jpeg = tiff.root_ifd().get_entry(PanasonicTag::JpegData)?;
    maker_notes::lens_model(jpeg.get_data())
}

fn short(ifd: &IFD, tag: u16) -> Option<u16> {
    ifd.get_entry(tag)?.value.get_u16(0).ok()?
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tags(raw_format: u16) -> Rw2Tags {
        Rw2Tags {
            raw_format,
            bits_per_sample: Some(12),
            black_levels: Some([129, 128, 130]),
            linearity_limit: Some(2626),
            data_offset: Some(0),
        }
    }

    #[test]
    fn black_levels_follow_the_cfa_and_the_format() {
        // Red and blue change places between the two patterns.
        assert_eq!(
            tags(4).black_levels(&CFA::new("RGGB")),
            Some(vec![144.0, 143.0, 143.0, 145.0])
        );
        assert_eq!(
            tags(4).black_levels(&CFA::new("GBRG")),
            Some(vec![143.0, 145.0, 144.0, 143.0])
        );
        assert_eq!(
            tags(5).black_levels(&CFA::new("RGGB")),
            Some(vec![129.0, 128.0, 128.0, 130.0])
        );
    }

    #[test]
    fn white_is_measured_only_where_the_data_passes_the_linearity_limit() {
        // The GM1S at ISO 100: green saturates, the others stay below.
        let saturated = |floor: &[f32]| vec![floor[0], 3335.0, floor[0]];
        assert_eq!(
            tags(4).white_levels(&[4095.0], saturated),
            [2626.0, 3335.0, 2626.0]
        );
        // Nothing beyond the limit, or a limit that is no lower than white.
        let dark = |floor: &[f32]| vec![floor[0]; 3];
        assert_eq!(tags(4).white_levels(&[4095.0], dark), [4095.0]);
        assert_eq!(tags(4).white_levels(&[2626.0], saturated), [2626.0]);
    }
}
