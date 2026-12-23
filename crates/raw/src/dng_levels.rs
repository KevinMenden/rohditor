//! The black level of a DNG as the file states it.

use rawler::decoders::{Decoder, FormatHint, WellKnownIFD};
use rawler::rawimage::RawImage;
use rawler::tags::DngTag;

use crate::{ImageRect, LevelPattern};

/// The black level pattern of a DNG from the sensor's first photosite on, or `None` when it
/// states none (or this is not a DNG).
///
/// `rawler` keeps the pattern where the file starts it, at the active area, which shifts it for
/// areas that begin on an odd photosite. It also drops the level for the bodies whose own RAW
/// files state a wrong one (the EOS 1000D), although their DNGs are right.
pub(crate) fn black_levels(
    decoder: &dyn Decoder,
    image: &RawImage,
    active: Option<ImageRect>,
) -> Option<LevelPattern> {
    if decoder.format_hint() != FormatHint::DNG {
        return None;
    }
    let ifd = decoder.ifd(WellKnownIFD::Raw).ok()??;
    let levels = ifd.get_entry(DngTag::BlackLevel)?;
    let (height, width) = ifd
        .get_entry(DngTag::BlackLevelRepeatDim)
        .filter(|dimensions| dimensions.count() == 2)
        .map_or((1, 1), |dimensions| {
            (dimensions.force_usize(0), dimensions.force_usize(1))
        });
    let count = levels.count() as usize;
    if count == 0 || width.checked_mul(height)?.checked_mul(image.cpp)? != count {
        return None;
    }
    let pattern = LevelPattern {
        values: (0..count).map(|index| levels.force_f32(index)).collect(),
        repeat_width: width,
        repeat_height: height,
        components_per_pixel: image.cpp,
    };
    let (x, y) = active.map_or((0, 0), |active| (active.x, active.y));
    Some(pattern.starting_at(width - x % width, height - y % height))
}
