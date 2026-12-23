//! Writing a Bayer [`RawFrame`] as a DNG that develops like its source.
//!
//! The file holds the whole sensor area as losslessly compressed 16-bit data in the first
//! directory, with the camera's JPEG in a second one. `rawler` supplies the TIFF container and the
//! lossless JPEG encoder; the tags are written here, because `rawler`'s own DNG writer rounds the
//! color matrices and white balance more coarsely than Rohditor reads them.
//!
//! [`write_dng`] only encodes. `rohditor-core` commits the file transactionally.

mod metadata;
mod tiles;

use std::io::{Seek, Write};

use rawler::decoders::{Decoder, WellKnownIFD};
use rawler::formats::tiff::writer::{DirectoryWriter, TiffWriter};
use rawler::formats::tiff::{CompressionMethod, PhotometricInterpretation as TiffPhotometric};
use rawler::formats::tiff::{TiffError, Value};
use rawler::tags::{DngTag, ExifTag, TiffCommonTag};
use rohditor_image::{BayerPattern, ImageError};
use thiserror::Error;

use crate::lens_correction;
use crate::{EncodedPreview, ImageRect, PhotometricInterpretation, RawFrame};

/// How the `Software` tag of every DNG written here starts.
const SOFTWARE: &str = "Rohditor";
/// The specification the tags follow, and the oldest one whose readers understand all of them
/// (lens correction opcodes came with 1.3).
const DNG_VERSION: [u8; 4] = [1, 4, 0, 0];
const DNG_BACKWARD_VERSION: [u8; 4] = [1, 3, 0, 0];

/// Bits set in `NewSubFileType` of a reduced-size image.
const PREVIEW_SUBFILE: u32 = 1;
const MAIN_SUBFILE: u32 = 0;

/// Why a frame could not be written as a DNG.
#[derive(Debug, Error)]
pub enum DngWriteError {
    #[error("only 2x2 Bayer mosaics can be saved as a DNG: {reason}")]
    NotBayer { reason: String },

    #[error("the frame cannot be saved as a DNG: {reason}")]
    InvalidFrame { reason: String },

    #[error("the DNG would be larger than the 4 GB a TIFF file can hold")]
    TooLarge,

    #[error("could not encode the DNG: {reason}")]
    Encoding { reason: String },

    #[error("could not write the DNG: {0}")]
    Io(#[from] std::io::Error),
}

impl From<TiffError> for DngWriteError {
    fn from(error: TiffError) -> Self {
        match error {
            TiffError::Io(source) => Self::Io(source),
            other => Self::Encoding {
                reason: other.to_string(),
            },
        }
    }
}

impl From<ImageError> for DngWriteError {
    fn from(error: ImageError) -> Self {
        Self::NotBayer {
            reason: error.to_string(),
        }
    }
}

/// Write `frame` to `output` as a 16-bit DNG, with `preview` as its embedded JPEG.
///
/// Levels, active area, crop, CFA pattern, as-shot white balance, color matrices, baseline
/// exposure, camera, orientation, capture metadata and embedded lens corrections all come from `frame.info`. The
/// lens corrections become DNG opcodes, whose polynomials follow the camera's curves closely but
/// not exactly.
///
/// # Errors
///
/// Fails for a frame that is not a 2x2 Bayer mosaic or whose metadata does not fit its samples,
/// for one too large for a TIFF file, and when `output` fails.
pub fn write_dng<W: Write + Seek>(
    output: W,
    frame: &RawFrame,
    preview: Option<&EncodedPreview>,
) -> Result<(), DngWriteError> {
    let layout = MosaicLayout::of(frame)?;
    let levels = metadata::Levels::of(&frame.info, layout.pattern)?;
    // Everything is encoded before the first byte is written: offsets are 32-bit and `rawler`
    // does not check them.
    let tiles = tiles::compress(&levels.uniform_samples(frame, layout.pattern), &layout)?;
    check_file_size(&tiles, preview)?;

    let mut tiff = TiffWriter::new(output)?;
    let mut root = DirectoryWriter::new();
    root.add_tag(TiffCommonTag::NewSubFileType, MAIN_SUBFILE);
    root.add_tag(DngTag::DNGVersion, DNG_VERSION);
    root.add_tag(DngTag::DNGBackwardVersion, DNG_BACKWARD_VERSION);
    let software = format!("{SOFTWARE} {}", env!("CARGO_PKG_VERSION"));
    root.add_tag(TiffCommonTag::Software, software);

    layout.add_tags(&mut root);
    levels.add_tags(&mut root, layout.active);
    metadata::add_camera(&mut root, &frame.info);
    metadata::add_color(&mut root, &frame.info);
    metadata::add_baseline_exposure(&mut root, &frame.info);
    if let Some(correction) = &frame.info.embedded_lens_correction {
        let opcodes = lens_correction::dng_opcodes(correction, layout.active, layout.developed);
        if let Some(vignette) = opcodes.list_2 {
            root.add_tag_undefined(DngTag::OpcodeList2, vignette);
        }
        if let Some(warp) = opcodes.list_3 {
            root.add_tag_undefined(DngTag::OpcodeList3, warp);
        }
    }
    tiles::write(&mut tiff, &mut root, &tiles)?;

    if let Some(preview) = preview {
        let offset = write_preview(&mut tiff, preview)?;
        root.add_tag(TiffCommonTag::SubIFDs, offset);
    }
    let exif = metadata::exif(&frame.info.capture).build(&mut tiff)?;
    root.add_tag(ExifTag::ExifOffset, exif);
    tiff.build(root)?;
    Ok(())
}

/// Whether `decoder` reads a DNG that [`write_dng`] wrote. Its white level is exact, so the
/// decoder must not measure another one on the data.
pub(crate) fn is_own_dng(decoder: &dyn Decoder) -> bool {
    let Ok(Some(root)) = decoder.ifd(WellKnownIFD::Root) else {
        return false;
    };
    root.get_entry(DngTag::DNGVersion).is_some()
        && root
            .get_entry(TiffCommonTag::Software)
            .and_then(|entry| entry.value.as_string())
            .is_some_and(|software| software.starts_with(SOFTWARE))
}

/// Where the mosaic's samples and areas lie, checked against its buffer.
struct MosaicLayout {
    width: usize,
    height: usize,
    row_stride: usize,
    /// The CFA pattern from the sensor's first photosite on.
    pattern: BayerPattern,
    active: ImageRect,
    /// The area that is developed: the crop, or the active area without one.
    developed: ImageRect,
    has_crop: bool,
}

impl MosaicLayout {
    fn of(frame: &RawFrame) -> Result<Self, DngWriteError> {
        let info = &frame.info;
        let PhotometricInterpretation::Cfa { pattern } = &info.photometric_interpretation else {
            return Err(DngWriteError::NotBayer {
                reason: format!("the frame is {:?}", info.photometric_interpretation),
            });
        };
        let pattern = BayerPattern::parse(&pattern.name, pattern.width, pattern.height)?;
        let samples = frame.row_stride.checked_mul(info.height);
        if info.width == 0
            || info.height == 0
            || info.components_per_pixel != 1
            || frame.row_stride < info.width
            || samples != Some(frame.mosaic.len())
        {
            return Err(invalid(format!(
                "{} samples do not make {}x{} photosites in rows of {}",
                frame.mosaic.len(),
                info.width,
                info.height,
                frame.row_stride
            )));
        }
        let whole = ImageRect {
            x: 0,
            y: 0,
            width: info.width,
            height: info.height,
        };
        let active = info.active_area.unwrap_or(whole);
        let developed = info.crop_area.unwrap_or(active);
        if !whole.contains(active) || !active.contains(developed) {
            return Err(invalid(format!(
                "the crop {developed:?} and the active area {active:?} do not lie inside each other"
            )));
        }
        Ok(Self {
            width: info.width,
            height: info.height,
            row_stride: frame.row_stride,
            pattern,
            active,
            developed,
            has_crop: info.crop_area.is_some(),
        })
    }

    fn add_tags(&self, ifd: &mut DirectoryWriter) {
        // The frame's buffer was checked and `check_file_size` bounds it, so these fit.
        let long = |value: usize| value as u32;
        let active = self.active;
        ifd.add_tag(TiffCommonTag::ImageWidth, long(self.width));
        ifd.add_tag(TiffCommonTag::ImageLength, long(self.height));
        ifd.add_tag(
            DngTag::ActiveArea,
            [
                active.y,
                active.x,
                active.y + active.height,
                active.x + active.width,
            ]
            .map(long),
        );
        if self.has_crop {
            let crop = self.developed;
            ifd.add_tag(
                DngTag::DefaultCropOrigin,
                [crop.x - active.x, crop.y - active.y].map(long),
            );
            ifd.add_tag(DngTag::DefaultCropSize, [crop.width, crop.height].map(long));
        }
        ifd.add_tag(TiffCommonTag::PhotometricInt, TiffPhotometric::CFA);
        ifd.add_tag(TiffCommonTag::SamplesPerPixel, 1_u16);
        ifd.add_tag(ExifTag::PlanarConfiguration, 1_u16);
        ifd.add_tag(TiffCommonTag::CFARepeatPatternDim, [2_u16, 2]);
        // The pattern starts at the active area. DNG numbers the colors like `channel_index`.
        let color = |x, y| {
            self.pattern
                .color_at(active.x + x, active.y + y)
                .channel_index() as u8
        };
        ifd.add_tag(
            TiffCommonTag::CFAPattern,
            [color(0, 0), color(1, 0), color(0, 1), color(1, 1)],
        );
        ifd.add_tag(DngTag::CFAPlaneColor, [0_u8, 1, 2]);
        ifd.add_tag(DngTag::CFALayout, 1_u16); // Square photosites.
    }
}

/// Refuse a file whose offsets would not fit the 32 bits TIFF has for them.
fn check_file_size(
    tiles: &[Vec<u8>],
    preview: Option<&EncodedPreview>,
) -> Result<(), DngWriteError> {
    /// More than the directories, their values and the padding between blocks take.
    const METADATA_BYTES: usize = 16 << 20;
    tiles
        .iter()
        .map(Vec::len)
        .chain(preview.map(|preview| preview.bytes.len()))
        .try_fold(METADATA_BYTES, usize::checked_add)
        .filter(|bytes| u32::try_from(*bytes).is_ok())
        .map(|_| ())
        .ok_or(DngWriteError::TooLarge)
}

/// Write the preview JPEG and its directory, and return the directory's offset.
fn write_preview<W: Write + Seek>(
    tiff: &mut TiffWriter<W>,
    preview: &EncodedPreview,
) -> Result<u32, DngWriteError> {
    let offset = tiff.write_data(&preview.bytes)?;
    let gray = preview.color_type == format!("{:?}", image::ColorType::L8);
    let (photometric, samples) = if gray {
        (TiffPhotometric::BlackIsZero, 1)
    } else {
        (TiffPhotometric::YCbCr, 3)
    };
    let mut ifd = DirectoryWriter::new();
    ifd.add_tag(TiffCommonTag::NewSubFileType, PREVIEW_SUBFILE);
    ifd.add_tag(TiffCommonTag::ImageWidth, preview.width);
    ifd.add_tag(TiffCommonTag::ImageLength, preview.height);
    ifd.add_value(TiffCommonTag::BitsPerSample, Value::Short(vec![8; samples]));
    ifd.add_tag(TiffCommonTag::Compression, CompressionMethod::ModernJPEG);
    ifd.add_tag(TiffCommonTag::PhotometricInt, photometric);
    ifd.add_tag(TiffCommonTag::SamplesPerPixel, samples as u16);
    ifd.add_tag(ExifTag::PlanarConfiguration, 1_u16);
    ifd.add_tag(TiffCommonTag::RowsPerStrip, preview.height);
    ifd.add_tag(TiffCommonTag::StripOffsets, offset);
    ifd.add_tag(TiffCommonTag::StripByteCounts, preview.bytes.len() as u32);
    Ok(ifd.build(tiff)?)
}

fn invalid(reason: String) -> DngWriteError {
    DngWriteError::InvalidFrame { reason }
}
