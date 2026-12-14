//! Checks on what the file says about the photo: orientation, the embedded
//! preview, the info panel's capture facts and the lens match.

use rohditor_core::{OpticsService, ProfileMatch, optics_query_from_info};
use rohditor_image::{DisplayRgbImage, Orientation};
use rohditor_raw::RawFileInfo;

use super::report::Check;

/// Capture facts every supported format must provide for the info panel.
const REQUIRED_CAPTURE_ROWS: [&str; 6] = [
    "Captured",
    "Camera",
    "Focal length",
    "Shutter",
    "Aperture",
    "ISO",
];
/// The preview and the developed crop may differ this much in aspect ratio
/// (a camera crops its JPEG slightly differently from the RAW's crop).
const MAX_PREVIEW_ASPECT_ERROR: f64 = 0.03;
/// A preview with a shorter long edge is a thumbnail (old Nikon bodies such as
/// the D2H embed only a letterboxed 160x120 one): too small to compare colors
/// with, and its aspect need not match the RAW's.
pub(super) const MIN_PREVIEW_LONG_EDGE: usize = 320;

/// Whether `camera` is only a thumbnail (see [`MIN_PREVIEW_LONG_EDGE`]).
pub(super) fn is_thumbnail(camera: &DisplayRgbImage<u8>) -> bool {
    camera.width().max(camera.height()) < MIN_PREVIEW_LONG_EDGE
}

pub(super) fn orientation(info: &RawFileInfo) -> Check {
    if info.orientation == Orientation::Unknown {
        Check::warn("orientation", "no orientation tag; shown as stored")
    } else {
        Check::pass("orientation", info.orientation.to_string())
    }
}

/// The embedded preview, already decoded and turned upright, against the
/// developed frame's upright dimensions.
pub(super) fn preview(
    camera: Option<&DisplayRgbImage<u8>>,
    developed: Option<(usize, usize)>,
) -> Check {
    let Some(camera) = camera else {
        return Check::warn(
            "preview",
            "no usable embedded preview: library thumbnails and the loading placeholder must \
             develop the RAW, and Matched uses its static look",
        );
    };
    let detail = format!("{}x{} upright", camera.width(), camera.height());
    if is_thumbnail(camera) {
        return Check::warn(
            "preview",
            format!("{detail}: only a thumbnail, so library thumbnails stay small"),
        );
    }
    let Some((width, height)) = developed else {
        return Check::pass("preview", detail);
    };
    let aspect = |width: usize, height: usize| width as f64 / height as f64;
    let error = (aspect(camera.width(), camera.height()) / aspect(width, height) - 1.0).abs();
    if error > MAX_PREVIEW_ASPECT_ERROR {
        Check::fail(
            "preview",
            format!(
                "{detail}, developed {width}x{height}: aspect differs by {:.1}% (orientation or crop mismatch)",
                error * 100.0
            ),
        )
    } else {
        Check::pass("preview", format!("{detail}, developed {width}x{height}"))
    }
}

/// The capture facts the info panel shows.
pub(super) fn capture(info: &RawFileInfo) -> Check {
    let rows = info.capture_rows();
    let missing: Vec<&str> = rows
        .iter()
        .filter(|row| row.value.is_none())
        .map(|row| row.label)
        .collect();
    let missing_required: Vec<&str> = missing
        .iter()
        .copied()
        .filter(|label| REQUIRED_CAPTURE_ROWS.contains(label))
        .collect();
    if !missing_required.is_empty() {
        Check::fail(
            "metadata",
            format!("missing {}", missing_required.join(", ")),
        )
    } else if missing.is_empty() {
        Check::pass("metadata", "all capture facts present")
    } else {
        Check::pass(
            "metadata",
            format!("optional facts missing: {}", missing.join(", ")),
        )
    }
}

/// The lens name as the decoder reports it, matched against Lensfun.
pub(super) fn optics(optics: &OpticsService, info: &RawFileInfo) -> Check {
    let lens = info
        .capture
        .lens_label()
        .unwrap_or_else(|| "no lens name".to_owned());
    match optics.profile_match(&optics_query_from_info(info)) {
        ProfileMatch::Unique(profile) => Check::pass(
            "optics",
            format!("{lens} → {} ({})", profile.lens, profile.camera),
        ),
        ProfileMatch::Ambiguous(candidates) => Check::warn(
            "optics",
            format!("{lens}: {} Lensfun profiles match", candidates.len()),
        ),
        ProfileMatch::MissingMetadata { fields } => Check::warn(
            "optics",
            format!(
                "{lens}: missing {}",
                fields
                    .iter()
                    .map(ToString::to_string)
                    .collect::<Vec<_>>()
                    .join(", ")
            ),
        ),
        ProfileMatch::CameraNotFound => {
            Check::warn("optics", format!("{lens}: camera not in Lensfun"))
        }
        ProfileMatch::LensNotFound => Check::warn("optics", format!("{lens}: lens not in Lensfun")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cli::qualify::report::Status;
    use rohditor_image::DisplayColorSpace;

    fn image(width: usize, height: usize) -> DisplayRgbImage<u8> {
        DisplayRgbImage::new(
            width,
            height,
            width * 3,
            DisplayColorSpace::SRGB,
            vec![0; width * height * 3],
        )
        .expect("valid test image")
    }

    #[test]
    fn preview_aspect_must_match_the_developed_frame() {
        let camera = image(600, 400);

        assert_eq!(
            preview(Some(&camera), Some((6000, 4000))).status,
            Status::Pass
        );
        // Upright 3:2 against a portrait develop: orientation is wrong somewhere.
        assert_eq!(
            preview(Some(&camera), Some((4000, 6000))).status,
            Status::Fail
        );
        assert_eq!(preview(None, Some((6000, 4000))).status, Status::Warn);
        // A letterboxed 4:3 thumbnail of a 3:2 photo.
        assert_eq!(
            preview(Some(&image(160, 120)), Some((6000, 4000))).status,
            Status::Warn
        );
    }
}
