//! Translating `rawler`'s metadata types into this crate's.

use rawler::Orientation as RawlerOrientation;
use rawler::decoders::{FormatHint, RawMetadata};
use rawler::imgop::Rect;
use rawler::rawimage::{RawImage, RawPhotometricInterpretation};
use rohditor_image::{CameraColorMatrix, CameraMatrixOrigin, Orientation};

use crate::layout;
use crate::{
    CaptureMetadata, CfaPattern, EmbeddedPreviewInfo, ImageRect, PhotometricInterpretation,
    RationalValue, RawFileInfo, SourceIdentity,
};

use super::source::{SourceEncoding, SourceLensMetadata};

pub(super) fn map_file_info(
    image: &RawImage,
    metadata: &RawMetadata,
    source_identity: SourceIdentity,
    embedded_preview: Option<EmbeddedPreviewInfo>,
    encoding: SourceEncoding,
    format_hint: FormatHint,
    source_lens: Option<&SourceLensMetadata>,
) -> RawFileInfo {
    let mut color_matrices = image
        .color_matrix
        .iter()
        .map(|(illuminant, values)| CameraColorMatrix {
            illuminant: format!("{illuminant:?}"),
            values: values.clone(),
            origin: if format_hint == FormatHint::DNG {
                CameraMatrixOrigin::EmbeddedDng
            } else {
                CameraMatrixOrigin::DecoderDatabase
            },
        })
        .collect::<Vec<_>>();
    color_matrices.sort_by(|left, right| left.illuminant.cmp(&right.illuminant));

    let (black_levels, white_levels) = layout::levels(image);
    let crop_area = image.crop_area.map(map_rect);
    RawFileInfo {
        format: format!("{format_hint:?}"),
        make: image.make.clone(),
        model: image.model.clone(),
        clean_make: image.clean_make.clone(),
        clean_model: image.clean_model.clone(),
        source_size_bytes: source_identity.size_bytes,
        source_identity: Some(source_identity),
        width: image.width,
        height: image.height,
        components_per_pixel: image.cpp,
        source_bits_per_sample: encoding.bits_per_sample,
        decoded_bits_per_sample: image.bps,
        compression: encoding.compression,
        active_area: layout::reconciled_active_area(image.active_area.map(map_rect), crop_area),
        crop_area,
        photometric_interpretation: map_photometric(&image.photometric),
        black_levels,
        white_levels,
        as_shot_white_balance: image.wb_coeffs.map(finite_value),
        xyz_to_camera: image.xyz_to_cam,
        color_matrices,
        orientation: metadata
            .exif
            .orientation
            .map(RawlerOrientation::from_u16)
            .map_or_else(|| map_orientation(image.orientation), map_orientation),
        capture: map_capture_metadata(metadata, source_lens),
        embedded_preview,
        embedded_lens_correction: None,
        baseline_exposure: None,
    }
}

pub(super) fn map_rect(rect: Rect) -> ImageRect {
    ImageRect {
        x: rect.p.x,
        y: rect.p.y,
        width: rect.d.w,
        height: rect.d.h,
    }
}

pub(super) fn map_photometric(value: &RawPhotometricInterpretation) -> PhotometricInterpretation {
    match value {
        RawPhotometricInterpretation::Cfa(config) => PhotometricInterpretation::Cfa {
            pattern: CfaPattern {
                name: config.cfa.name.clone(),
                width: config.cfa.width,
                height: config.cfa.height,
            },
        },
        RawPhotometricInterpretation::LinearRaw => PhotometricInterpretation::LinearRaw,
        RawPhotometricInterpretation::BlackIsZero => PhotometricInterpretation::BlackIsZero,
    }
}

pub(super) fn map_orientation(value: RawlerOrientation) -> Orientation {
    match value {
        RawlerOrientation::Normal => Orientation::Normal,
        RawlerOrientation::HorizontalFlip => Orientation::HorizontalFlip,
        RawlerOrientation::Rotate180 => Orientation::Rotate180,
        RawlerOrientation::VerticalFlip => Orientation::VerticalFlip,
        RawlerOrientation::Transpose => Orientation::Transpose,
        RawlerOrientation::Rotate90 => Orientation::Rotate90,
        RawlerOrientation::Transverse => Orientation::Transverse,
        RawlerOrientation::Rotate270 => Orientation::Rotate270,
        RawlerOrientation::Unknown => Orientation::Unknown,
    }
}

pub(super) fn map_capture_metadata(
    metadata: &RawMetadata,
    source_lens: Option<&SourceLensMetadata>,
) -> CaptureMetadata {
    let exif = &metadata.exif;
    CaptureMetadata {
        iso: exif
            .iso_speed
            .or(exif.recommended_exposure_index)
            .or(exif.iso_speed_ratings.map(u32::from)),
        exposure_time: exif.exposure_time.map(map_rational),
        aperture: exif.fnumber.map(map_rational),
        focal_length: exif.focal_length.map(map_rational),
        focus_distance: exif.subject_distance.and_then(map_positive_rational),
        captured_at: exif
            .date_time_original
            .clone()
            .or_else(|| exif.create_date.clone()),
        lens_make: exif
            .lens_make
            .clone()
            .or_else(|| source_lens.and_then(|lens| lens.lens_make.clone())),
        lens_model: exif
            .lens_model
            .clone()
            .or_else(|| source_lens.and_then(|lens| lens.lens_model.clone())),
    }
}

pub(super) fn map_rational(value: rawler::formats::tiff::Rational) -> RationalValue {
    RationalValue {
        numerator: value.n,
        denominator: value.d,
    }
}

pub(super) fn map_positive_rational(
    value: rawler::formats::tiff::Rational,
) -> Option<RationalValue> {
    let mapped = map_rational(value);
    let numeric = mapped.as_f64()?;
    (numeric.is_finite() && numeric > 0.0).then_some(mapped)
}

pub(super) fn finite_value(value: f32) -> Option<f32> {
    value.is_finite().then_some(value)
}

#[cfg(test)]
mod tests {
    use super::{SourceLensMetadata, map_capture_metadata, map_positive_rational};
    use crate::RationalValue;

    #[test]
    fn subject_distance_keeps_positive_exif_rationals() {
        let mapped = map_positive_rational(rawler::formats::tiff::Rational { n: 35, d: 2 });
        assert_eq!(
            mapped,
            Some(RationalValue {
                numerator: 35,
                denominator: 2,
            })
        );
    }

    #[test]
    fn subject_distance_discards_zero_and_invalid_rationals() {
        assert_eq!(
            map_positive_rational(rawler::formats::tiff::Rational { n: 0, d: 1 }),
            None
        );
        assert_eq!(
            map_positive_rational(rawler::formats::tiff::Rational { n: 1, d: 0 }),
            None
        );
    }

    #[test]
    fn source_lens_metadata_fills_missing_values_without_overriding_resolved_values() {
        let mut metadata = rawler::decoders::RawMetadata::default();
        metadata.exif.lens_make = Some("Resolved make".to_owned());
        metadata.exif.lens_model = Some("Resolved model".to_owned());

        let source_lens = SourceLensMetadata {
            lens_make: Some("Source make".to_owned()),
            lens_model: Some("Source model".to_owned()),
        };
        let capture = map_capture_metadata(&metadata, Some(&source_lens));
        assert_eq!(capture.lens_make.as_deref(), Some("Resolved make"));
        assert_eq!(capture.lens_model.as_deref(), Some("Resolved model"));

        metadata.exif.lens_make = None;
        metadata.exif.lens_model = None;
        let capture = map_capture_metadata(&metadata, Some(&source_lens));
        assert_eq!(capture.lens_make.as_deref(), Some("Source make"));
        assert_eq!(capture.lens_model.as_deref(), Some("Source model"));
    }
}
