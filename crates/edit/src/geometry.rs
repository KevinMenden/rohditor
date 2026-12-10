use rohditor_image::Orientation;
use serde::{Deserialize, Serialize};

use crate::EditError;

/// Geometry controls which affect the final developed-image coordinate map.
///
/// `crop` is deliberately late, after all pixel adjustments. Its coordinates
/// are normalized pixel edges in the already oriented developed canvas.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
pub struct GeometryAdjustments {
    #[serde(default)]
    pub orientation_override: Option<Orientation>,
    #[serde(default)]
    pub crop: Option<NormalizedCropRect>,
}

impl GeometryAdjustments {
    /// The orientation the photo is shown in: the override, or else the source's own.
    #[must_use]
    pub fn orientation(&self, source_orientation: Orientation) -> Orientation {
        self.orientation_override.unwrap_or(source_orientation)
    }

    /// Turn or mirror what is shown by `change` (e.g. [`Orientation::Rotate90`] for a quarter
    /// turn clockwise), with the crop following the image so it keeps the same content.
    ///
    /// An orientation equal to the source's own is stored as `None`.
    #[must_use]
    pub fn reoriented(&self, source_orientation: Orientation, change: Orientation) -> Self {
        let orientation = self.orientation(source_orientation).then(change);
        // `then` maps `Unknown` to `Normal`, so this compares like with like.
        let source = source_orientation.then(Orientation::Normal);
        Self {
            orientation_override: (orientation != source).then_some(orientation),
            crop: self.crop.map(|crop| crop.reoriented(change)),
        }
    }
}

/// A non-destructive rectangle in the full oriented developed canvas.
///
/// Left/top edges are inclusive and right/bottom edges exclusive after the
/// core resolves the normalized edges to concrete pixel boundaries.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct NormalizedCropRect {
    pub left: f64,
    pub top: f64,
    pub right: f64,
    pub bottom: f64,
}

impl NormalizedCropRect {
    /// The complete canvas. Call [`Self::canonicalized`] before storing it in
    /// a recipe so neutral geometry remains represented by `None`.
    pub const FULL_FRAME: Self = Self {
        left: 0.0,
        top: 0.0,
        right: 1.0,
        bottom: 1.0,
    };

    #[must_use]
    pub fn is_full_frame(self) -> bool {
        self == Self::FULL_FRAME
    }

    /// Returns `None` for the neutral full-frame rectangle.
    #[must_use]
    pub fn canonicalized(self) -> Option<Self> {
        (!self.is_full_frame()).then_some(self)
    }

    /// The same region of the image after what is shown is turned or mirrored by `change`.
    ///
    /// The edges are first rounded to multiples of 2⁻⁵³ (a change below 10⁻¹⁶), on which
    /// `1 - edge` is exact: so four quarter turns, or two mirrors, give back the identical rect.
    #[must_use]
    pub fn reoriented(self, change: Orientation) -> Self {
        let a = change.output_point((snap(self.left), snap(self.top)));
        let b = change.output_point((snap(self.right), snap(self.bottom)));
        Self {
            left: a.0.min(b.0),
            top: a.1.min(b.1),
            right: a.0.max(b.0),
            bottom: a.1.max(b.1),
        }
    }

    pub(crate) fn validate(self) -> Result<(), EditError> {
        for (field, value) in [
            ("geometry.crop.left", self.left),
            ("geometry.crop.top", self.top),
            ("geometry.crop.right", self.right),
            ("geometry.crop.bottom", self.bottom),
        ] {
            if !value.is_finite() || !(0.0..=1.0).contains(&value) {
                return Err(EditError {
                    field,
                    reason: "must be finite and within 0.0..=1.0".to_owned(),
                });
            }
        }
        if self.left >= self.right {
            return Err(EditError {
                field: "geometry.crop",
                reason: "left must be less than right".to_owned(),
            });
        }
        if self.top >= self.bottom {
            return Err(EditError {
                field: "geometry.crop",
                reason: "top must be less than bottom".to_owned(),
            });
        }
        Ok(())
    }
}

/// The nearest multiple of 2⁻⁵³. Edges of at least 0.5 are multiples already.
fn snap(edge: f64) -> f64 {
    const SCALE: f64 = (1_u64 << 53) as f64;
    (edge * SCALE).round() / SCALE
}

#[cfg(test)]
mod tests {
    use rohditor_image::Orientation;

    use super::{GeometryAdjustments, NormalizedCropRect};

    /// Off the 2⁻⁵³ grid below 0.5, and asymmetric.
    const CROP: NormalizedCropRect = NormalizedCropRect {
        left: 0.1,
        top: 0.3,
        right: 0.7,
        bottom: 0.95,
    };

    #[test]
    fn a_crop_turns_with_the_image() {
        let turned = CROP.reoriented(Orientation::Rotate90);
        // The left edge goes to the top, the bottom edge to the left.
        assert!((turned.left - 0.05).abs() < 1e-12, "{turned:?}");
        assert!((turned.top - 0.1).abs() < 1e-12, "{turned:?}");
        assert!((turned.right - 0.7).abs() < 1e-12, "{turned:?}");
        assert!((turned.bottom - 0.7).abs() < 1e-12, "{turned:?}");
        let mirrored = CROP.reoriented(Orientation::HorizontalFlip);
        assert!((mirrored.left - 0.3).abs() < 1e-12, "{mirrored:?}");
        assert!((mirrored.right - 0.9).abs() < 1e-12, "{mirrored:?}");
        assert!((mirrored.top - CROP.top).abs() < 1e-16, "{mirrored:?}");
        assert_eq!(mirrored.bottom, CROP.bottom);
    }

    #[test]
    fn four_quarter_turns_or_two_mirrors_give_back_the_identical_geometry() {
        for source in [
            Orientation::Normal,
            Orientation::Rotate90,
            Orientation::Unknown,
        ] {
            for orientation_override in [None, Some(Orientation::Transverse)] {
                let geometry = GeometryAdjustments {
                    orientation_override,
                    crop: Some(CROP),
                };
                for (change, times) in [
                    (Orientation::Rotate90, 4),
                    (Orientation::Rotate270, 4),
                    (Orientation::HorizontalFlip, 2),
                    (Orientation::VerticalFlip, 2),
                ] {
                    let mut turned = geometry.clone();
                    for step in 1..=times {
                        turned = turned.reoriented(source, change);
                        let back = turned.orientation(source) == geometry.orientation(source);
                        assert_eq!(back, step == times, "{source} {change} step {step}");
                    }
                    // Only the sub-1e-16 snap of the first step tells them apart.
                    assert_eq!(turned.orientation_override, orientation_override);
                    let crop = turned.crop.expect("crop kept");
                    assert!((crop.left - CROP.left).abs() < 1e-16, "{crop:?}");
                    assert!((crop.top - CROP.top).abs() < 1e-16, "{crop:?}");
                    assert_eq!((crop.right, crop.bottom), (CROP.right, CROP.bottom));
                    // From then on the round trip is exact.
                    let mut again = turned.clone();
                    for _ in 0..times {
                        again = again.reoriented(source, change);
                    }
                    assert_eq!(again, turned, "{source} {change}");
                }
            }
        }
    }

    #[test]
    fn the_source_orientation_is_stored_as_no_override() {
        let geometry = GeometryAdjustments::default();
        let turned = geometry.reoriented(Orientation::Rotate90, Orientation::Rotate90);
        assert_eq!(turned.orientation_override, Some(Orientation::Rotate180));
        let back = turned.reoriented(Orientation::Rotate90, Orientation::Rotate270);
        assert_eq!(back, geometry);
        let turned = geometry.reoriented(Orientation::Unknown, Orientation::Rotate90);
        assert_eq!(turned.orientation_override, Some(Orientation::Rotate90));
        let back = turned.reoriented(Orientation::Unknown, Orientation::Rotate270);
        assert_eq!(back, geometry);
    }

    #[test]
    fn full_frame_canonicalizes_to_none() {
        assert_eq!(NormalizedCropRect::FULL_FRAME.canonicalized(), None);
    }

    #[test]
    fn validation_rejects_non_finite_inverted_and_out_of_range_rectangles() {
        for crop in [
            NormalizedCropRect {
                left: f64::NAN,
                ..NormalizedCropRect::FULL_FRAME
            },
            NormalizedCropRect {
                left: 0.8,
                right: 0.2,
                ..NormalizedCropRect::FULL_FRAME
            },
            NormalizedCropRect {
                bottom: 1.1,
                ..NormalizedCropRect::FULL_FRAME
            },
        ] {
            assert!(crop.validate().is_err());
        }
    }
}
