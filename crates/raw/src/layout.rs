//! Decisions about the sensor layout and levels that Rohditor makes on top of
//! what `rawler` reports, found by the format qualification
//! (`crates/raw/QUALIFICATION.md`).

use std::path::Path;

use rawler::decoders::FormatHint;
use rawler::rawimage::{RawImage, RawPhotometricInterpretation};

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
/// Developed are 2x2 Bayer mosaics and RGB linear DNGs (phones, DNG
/// converters). Monochrome linear DNGs are not, and other multi-component data
/// is a camera's reduced-size RGB mode, such as Canon's sRAW and mRAW.
pub(crate) fn refuse_unsupported(
    image: &RawImage,
    format_hint: FormatHint,
    path: &Path,
) -> Result<(), RawError> {
    let cfa = match &image.photometric {
        RawPhotometricInterpretation::Cfa(config) => Some((config.cfa.width, config.cfa.height)),
        _ => None,
    };
    match unsupported_layout(format_hint, cfa, image.cpp) {
        None => Ok(()),
        Some(reason) => Err(RawError::Unsupported {
            path: path.to_path_buf(),
            reason: format!("{} {} {reason}", image.clean_make, image.clean_model),
        }),
    }
}

/// Why sensor data with this color filter array (width and height, `None`
/// when the data is not a mosaic) and component count cannot be developed.
fn unsupported_layout(
    format_hint: FormatHint,
    cfa: Option<(usize, usize)>,
    components_per_pixel: usize,
) -> Option<String> {
    match cfa {
        Some((2, 2)) if components_per_pixel == 1 => None,
        Some((width, height)) if (width, height) != (2, 2) => Some(format!(
            "has a {width}x{height} color filter array (such as Fujifilm X-Trans); only 2x2 \
             Bayer mosaics are supported"
        )),
        // Linear (already demosaiced) RGB, as phones and converters write.
        None if format_hint == FormatHint::DNG && components_per_pixel == 3 => None,
        None if format_hint == FormatHint::DNG => Some(format!(
            "is a linear DNG with {components_per_pixel} components per pixel (such as from a \
             monochrome camera); only RGB linear DNGs are supported"
        )),
        None if components_per_pixel == 1 => None,
        _ => Some(format!(
            "stores reduced-size RGB ({components_per_pixel} components per pixel, such as Canon \
             sRAW or mRAW); only full-size RAW is supported"
        )),
    }
}

/// A variant `rawler` reports as a decoder failure although the file is fine,
/// which would read as a corrupt file: the reason to refuse it as unsupported
/// instead, recognized by `rawler`'s message.
pub(crate) fn unsupported_variant(rawler_reason: &str) -> Option<String> {
    let what = if rawler_reason.starts_with("NEF compression Some(HighEfficency") {
        // HE and HE* are TicoRAW-based.
        "Nikon High Efficiency compression (HE or HE*) is not supported; only Lossless, Lossy \
         and uncompressed NEF are"
    } else if rawler_reason.starts_with("TODO: Unsupported DNG compression") {
        "this DNG compression is not supported"
    } else {
        return None;
    };
    Some(format!("{what} ({rawler_reason})"))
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
    fn mosaics_and_rgb_linear_dngs_are_developed() {
        assert_eq!(unsupported_layout(FormatHint::CR3, Some((2, 2)), 1), None);
        assert_eq!(unsupported_layout(FormatHint::DNG, Some((2, 2)), 1), None);
        let refusal = |hint, cfa, cpp| unsupported_layout(hint, cfa, cpp).unwrap_or_default();
        assert!(refusal(FormatHint::DNG, Some((6, 6)), 1).contains("X-Trans"));
        assert_eq!(unsupported_layout(FormatHint::DNG, None, 3), None);
        // Monochrome bodies write linear DNGs with one component.
        assert!(refusal(FormatHint::DNG, None, 1).contains("monochrome"));
        assert!(refusal(FormatHint::DNG, None, 4).contains("linear DNG"));
        assert!(refusal(FormatHint::CR2, Some((2, 2)), 3).contains("sRAW"));
    }

    #[test]
    fn variants_rawler_cannot_read_are_unsupported_not_corrupt() {
        let he = unsupported_variant("NEF compression Some(HighEfficency) is not supported");
        assert!(he.is_some_and(|reason| reason.starts_with("Nikon High Efficiency")));
        assert!(
            unsupported_variant("NEF compression Some(HighEfficencyStar) is not supported")
                .is_some()
        );
        assert!(unsupported_variant("TODO: Unsupported DNG compression").is_some());
        assert_eq!(
            unsupported_variant("Failed to find a suitable IFD in NEF decoder"),
            None
        );
    }

    #[test]
    fn touching_edges_count_as_inside() {
        let active = rect(10, 10, 100, 100);

        assert!(contains(active, active));
        assert!(!contains(active, rect(9, 10, 100, 100)));
        assert!(!contains(active, rect(10, 10, 101, 100)));
    }
}
