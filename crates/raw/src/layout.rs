//! Decisions about the sensor layout and levels that Rohditor makes on top of
//! what `rawler` reports, found by the format qualification
//! (`crates/raw/QUALIFICATION.md`).

use std::path::Path;

use rawler::decoders::FormatHint;
use rawler::rawimage::RawImage;

use crate::{ImageRect, LevelPattern, RawError};

/// Black and white levels of a decoded image.
///
/// Some bodies (older Canons, for example) have no black level in their
/// metadata; `rawler` then measures it on the masked border, which only the
/// full decode can do. A metadata-only probe reports 0 for them, so these
/// levels must be taken again from the decoded image.
pub(crate) fn levels(image: &RawImage) -> (LevelPattern, Vec<f32>) {
    (
        LevelPattern {
            values: image.blacklevel.as_vec(),
            repeat_width: image.blacklevel.width,
            repeat_height: image.blacklevel.height,
            components_per_pixel: image.blacklevel.cpp,
        },
        image.whitelevel.as_vec(),
    )
}

/// The active area, unless the file's own crop lies outside it.
///
/// The crop is read from the file, while the active area of many bodies comes
/// from `rawler`'s camera database. When they contradict each other, the
/// database is wrong for this body (the EOS R5 Mark II's active area starts
/// in its masked border, for example), so the crop becomes the active area.
pub(crate) fn reconciled_active_area(
    active: Option<ImageRect>,
    crop: Option<ImageRect>,
) -> Option<ImageRect> {
    match (active, crop) {
        (Some(active), Some(crop)) if !contains(active, crop) => Some(crop),
        _ => active,
    }
}

fn contains(outer: ImageRect, inner: ImageRect) -> bool {
    inner.x >= outer.x
        && inner.y >= outer.y
        && inner.x.saturating_add(inner.width) <= outer.x.saturating_add(outer.width)
        && inner.y.saturating_add(inner.height) <= outer.y.saturating_add(outer.height)
}

/// Refuse sensor data the pipeline cannot develop, with a reason a person can
/// act on, instead of letting it fail later on a metadata check.
///
/// Only Bayer mosaics are developed so far. Linear DNGs are left to the
/// pipeline (#190); other multi-component data is a camera's reduced-size
/// RGB mode, such as Canon's sRAW and mRAW.
pub(crate) fn refuse_unsupported(
    image: &RawImage,
    format_hint: FormatHint,
    path: &Path,
) -> Result<(), RawError> {
    if image.cpp == 1 || format_hint == FormatHint::DNG {
        return Ok(());
    }
    Err(RawError::Unsupported {
        path: path.to_path_buf(),
        reason: format!(
            "{} {} stores reduced-size RGB ({} components per pixel, such as Canon sRAW or \
             mRAW); only full-size RAW is supported",
            image.clean_make, image.clean_model, image.cpp
        ),
    })
}

/// `rawler` reports Nikon's High Efficiency compression (HE and HE*,
/// TicoRAW-based) as a decoder failure, which would read as a corrupt file.
/// Recognize it by `rawler`'s message so it is refused as unsupported instead.
pub(crate) fn is_unsupported_variant(rawler_reason: &str) -> bool {
    rawler_reason.starts_with("NEF compression Some(HighEfficency")
}

pub(crate) fn unsupported_variant_reason(rawler_reason: &str) -> String {
    format!(
        "Nikon High Efficiency compression (HE or HE*) is not supported; only Lossless, Lossy \
         and uncompressed NEF are ({rawler_reason})"
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rect(x: usize, y: usize, width: usize, height: usize) -> ImageRect {
        ImageRect {
            x,
            y,
            width,
            height,
        }
    }

    #[test]
    fn a_crop_inside_the_active_area_keeps_it() {
        let active = rect(136, 42, 6744, 4502);
        let crop = rect(148, 54, 6720, 4480);

        assert_eq!(
            reconciled_active_area(Some(active), Some(crop)),
            Some(active)
        );
        assert_eq!(reconciled_active_area(Some(active), None), Some(active));
        assert_eq!(reconciled_active_area(None, Some(crop)), None);
    }

    #[test]
    fn a_crop_outside_the_active_area_replaces_it() {
        // EOS R5 Mark II: the database's active area begins in the masked
        // border, and the file's crop ends past it.
        let active = rect(132, 160, 5110, 3406);
        let crop = rect(272, 172, 5088, 3392);

        assert_eq!(reconciled_active_area(Some(active), Some(crop)), Some(crop));
    }

    #[test]
    fn nikon_high_efficiency_is_an_unsupported_variant() {
        assert!(is_unsupported_variant(
            "NEF compression Some(HighEfficency) is not supported"
        ));
        assert!(is_unsupported_variant(
            "NEF compression Some(HighEfficencyStar) is not supported"
        ));
        assert!(!is_unsupported_variant(
            "Failed to find a suitable IFD in NEF decoder"
        ));
    }

    #[test]
    fn touching_edges_count_as_inside() {
        let active = rect(10, 10, 100, 100);

        assert!(contains(active, active));
        assert!(!contains(active, rect(9, 10, 100, 100)));
        assert!(!contains(active, rect(10, 10, 101, 100)));
    }
}
