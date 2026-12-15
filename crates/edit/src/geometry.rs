#[path = "geometry/canvas.rs"]
mod canvas;
#[path = "geometry/keystone.rs"]
mod keystone;

use rohditor_image::Orientation;
use serde::{Deserialize, Serialize};

pub use canvas::{
    CROP_TOLERANCE_PIXELS, STRAIGHTEN_LIMIT_DEGREES, TransformedCanvas, canonical_degrees,
    straighten_angle_for_line,
};
pub use keystone::Keystone;

use crate::EditError;

/// Geometry controls which affect the final developed-image coordinate map.
///
/// `crop` is deliberately late, after all pixel adjustments. Its coordinates
/// are normalized pixel edges in the already oriented developed canvas, in which the photo is
/// warped by `keystone` and then turned by `straighten_degrees`; the crop must lie inside the
/// transformed photo.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
pub struct GeometryAdjustments {
    #[serde(default)]
    pub orientation_override: Option<Orientation>,
    /// Corrects the perspective of the oriented photo, before it is straightened. Neutral is
    /// left out of a sidecar.
    #[serde(default, skip_serializing_if = "is_neutral")]
    pub keystone: Keystone,
    /// Turns the oriented photo around the centre of its canvas, clockwise on screen for a
    /// positive angle, within ±[`STRAIGHTEN_LIMIT_DEGREES`]. Neutral 0 is left out of a sidecar.
    #[serde(default, skip_serializing_if = "is_zero")]
    pub straighten_degrees: f64,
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
        // A mirror turns the other way round.
        let straighten_degrees = if change.mirrors() {
            canonical_degrees(-self.straighten_degrees)
        } else {
            self.straighten_degrees
        };
        Self {
            orientation_override: (orientation != source).then_some(orientation),
            keystone: self.keystone.reoriented(change),
            straighten_degrees,
            crop: self.crop.map(|crop| crop.reoriented(change)),
        }
    }

    /// Whether the photo is warped or turned in its canvas, so that a crop must keep inside it.
    #[must_use]
    pub fn is_transformed(&self) -> bool {
        self.straighten_degrees != 0.0 || !self.keystone.is_neutral()
    }

    /// The oriented canvas of `canvas` pixels with the photo transformed in it.
    #[must_use]
    pub fn canvas(&self, canvas: (usize, usize)) -> TransformedCanvas {
        TransformedCanvas::new(canvas, self.keystone, self.straighten_degrees)
    }

    /// Straighten by `degrees` (clamped to the limit), fitting the crop as
    /// [`Self::transformed`] does.
    #[must_use]
    pub fn straightened(&self, canvas: (usize, usize), degrees: f64) -> Self {
        self.transformed(canvas, self.keystone, degrees)
    }

    /// Correct the perspective by `keystone` (clamped to its limits), fitting the crop as
    /// [`Self::transformed`] does.
    #[must_use]
    pub fn keystoned(&self, canvas: (usize, usize), keystone: Keystone) -> Self {
        self.transformed(canvas, keystone, self.straighten_degrees)
    }

    /// Warp by `keystone` and straighten by `degrees` on an oriented canvas of `canvas` pixels,
    /// fitting the crop Lightroom-style so that it stays inside the transformed photo:
    /// - without a crop, or with the one the transform chose before, the crop becomes the
    ///   largest one at the canvas's aspect (none at all for an untransformed photo);
    /// - a crop of the user's own shrinks just enough to fit, at the same aspect.
    #[must_use]
    pub fn transformed(&self, canvas: (usize, usize), keystone: Keystone, degrees: f64) -> Self {
        let before = self.canvas(canvas);
        let next = Self {
            orientation_override: self.orientation_override,
            keystone: keystone.canonical(),
            straighten_degrees: canonical_degrees(degrees),
            crop: None,
        };
        let after = next.canvas(canvas);
        let chosen = self
            .crop
            .is_none_or(|crop| crop.is_close_to(before.largest_crop(before.aspect())));
        let crop = if chosen {
            next.is_transformed()
                .then(|| after.largest_crop(after.aspect()))
        } else {
            self.crop.map(|crop| after.fit(crop))
        };
        Self {
            crop: crop.and_then(NormalizedCropRect::canonicalized),
            ..next
        }
    }

    pub(crate) fn validate(&self) -> Result<(), EditError> {
        if self.orientation_override == Some(Orientation::Unknown) {
            return Err(EditError {
                field: "geometry.orientation_override",
                reason: "unknown is metadata state, not a usable override".to_owned(),
            });
        }
        let degrees = self.straighten_degrees;
        if !degrees.is_finite() || degrees.abs() > STRAIGHTEN_LIMIT_DEGREES {
            return Err(EditError {
                field: "geometry.straighten_degrees",
                reason: format!("must be finite and within ±{STRAIGHTEN_LIMIT_DEGREES} degrees"),
            });
        }
        self.keystone.validate()?;
        if let Some(crop) = self.crop {
            crop.validate()?;
        }
        Ok(())
    }
}

#[allow(clippy::trivially_copy_pass_by_ref)] // serde passes a reference
fn is_zero(value: &f64) -> bool {
    *value == 0.0
}

#[allow(clippy::trivially_copy_pass_by_ref)] // serde passes a reference
fn is_neutral(keystone: &Keystone) -> bool {
    keystone.is_neutral()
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

    /// Whether every edge is within 10⁻⁹ of `other`'s: the same crop, but for rounding.
    #[must_use]
    pub fn is_close_to(self, other: Self) -> bool {
        [
            self.left - other.left,
            self.top - other.top,
            self.right - other.right,
            self.bottom - other.bottom,
        ]
        .into_iter()
        .all(|difference| difference.abs() < 1.0e-9)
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
                    keystone: super::Keystone::NEUTRAL,
                    straighten_degrees: 0.0,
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

    const CANVAS: (usize, usize) = (600, 400);

    #[test]
    fn straightening_without_a_crop_chooses_the_largest_one_and_back_removes_it() {
        let straight = GeometryAdjustments::default().straightened(CANVAS, 5.0);
        assert_eq!(straight.straighten_degrees, 5.0);
        let crop = straight.crop.expect("chosen crop");
        let canvas = super::TransformedCanvas::straightened(CANVAS, 5.0);
        assert!(crop.is_close_to(canvas.largest_crop(1.5)));
        // A larger angle grows the chosen crop's margins, and a smaller one shrinks them.
        let more = straight.straightened(CANVAS, 10.0).crop.expect("crop");
        assert!(more.left > crop.left);
        let less = straight.straightened(CANVAS, 2.0).crop.expect("crop");
        assert!(less.left < crop.left);
        assert_eq!(
            straight.straightened(CANVAS, -0.0),
            GeometryAdjustments::default()
        );
    }

    #[test]
    fn straightening_shrinks_a_users_crop_to_fit_and_never_grows_it() {
        let geometry = GeometryAdjustments {
            crop: Some(CROP),
            ..GeometryAdjustments::default()
        };
        let straight = geometry.straightened(CANVAS, 6.0);
        let crop = straight.crop.expect("crop");
        assert!(super::TransformedCanvas::straightened(CANVAS, 6.0).contains(crop, 1e-9));
        assert!(crop.right - crop.left < CROP.right - CROP.left);
        let back = straight.straightened(CANVAS, 0.0);
        assert_eq!(back.crop, Some(crop));
        assert_eq!(back.straighten_degrees, 0.0);
    }

    #[test]
    fn a_keystone_correction_fits_the_crop_like_straightening() {
        let keystone = super::Keystone {
            vertical: 0.5,
            horizontal: 0.0,
        };
        // Without a crop it chooses the largest one, and neutral again removes it.
        let corrected = GeometryAdjustments::default().keystoned(CANVAS, keystone);
        assert_eq!(corrected.keystone, keystone);
        let crop = corrected.crop.expect("chosen crop");
        assert!(crop.is_close_to(corrected.canvas(CANVAS).largest_crop(1.5)));
        let both = corrected.straightened(CANVAS, 3.0);
        assert!(both.canvas(CANVAS).contains(both.crop.expect("crop"), 1e-9));
        assert_eq!(
            corrected.keystoned(CANVAS, super::Keystone::NEUTRAL),
            GeometryAdjustments::default()
        );
        // A crop of the user's own shrinks to fit.
        let geometry = GeometryAdjustments {
            crop: Some(CROP),
            ..GeometryAdjustments::default()
        };
        let fitted = geometry.keystoned(CANVAS, keystone);
        let crop = fitted.crop.expect("crop");
        assert!(fitted.canvas(CANVAS).contains(crop, 1e-9));
        assert!(crop.right - crop.left < CROP.right - CROP.left);
        // A quarter turn makes it a horizontal correction.
        let turned = corrected.reoriented(Orientation::Normal, Orientation::Rotate90);
        assert_eq!(turned.keystone.horizontal, 0.5);
    }

    #[test]
    fn a_neutral_keystone_is_left_out_of_the_sidecar() {
        let json = serde_json::to_string(&GeometryAdjustments::default()).expect("json");
        assert!(!json.contains("keystone"), "{json}");
        let keystone = super::Keystone {
            vertical: 0.0,
            horizontal: -0.25,
        };
        let geometry = GeometryAdjustments::default().keystoned(CANVAS, keystone);
        let json = serde_json::to_string(&geometry).expect("json");
        assert!(
            json.contains("\"keystone\":{\"horizontal\":-0.25}"),
            "{json}"
        );
        let back: GeometryAdjustments = serde_json::from_str(&json).expect("parse");
        assert_eq!(back, geometry);
        let invalid = GeometryAdjustments {
            keystone: super::Keystone {
                vertical: 2.0,
                horizontal: 0.0,
            },
            ..GeometryAdjustments::default()
        };
        assert!(invalid.validate().is_err());
    }

    #[test]
    fn a_mirror_turns_the_straighten_angle_the_other_way() {
        let geometry = GeometryAdjustments::default().straightened(CANVAS, 4.0);
        let turned = geometry.reoriented(Orientation::Normal, Orientation::Rotate90);
        assert_eq!(turned.straighten_degrees, 4.0);
        let mirrored = geometry.reoriented(Orientation::Normal, Orientation::HorizontalFlip);
        assert_eq!(mirrored.straighten_degrees, -4.0);
        let back = mirrored.reoriented(Orientation::Normal, Orientation::HorizontalFlip);
        assert_eq!(back.straighten_degrees, 4.0);
        let (back, crop) = (back.crop.expect("crop"), geometry.crop.expect("crop"));
        assert!(back.is_close_to(crop), "{back:?}");
    }

    #[test]
    fn validation_rejects_an_angle_beyond_the_limit() {
        for degrees in [45.5, -90.0, f64::INFINITY] {
            let geometry = GeometryAdjustments {
                straighten_degrees: degrees,
                ..GeometryAdjustments::default()
            };
            assert!(geometry.validate().is_err(), "{degrees}");
        }
        let geometry = GeometryAdjustments {
            straighten_degrees: -45.0,
            ..GeometryAdjustments::default()
        };
        assert!(geometry.validate().is_ok());
    }

    #[test]
    fn a_neutral_angle_is_left_out_of_the_sidecar() {
        let json = serde_json::to_string(&GeometryAdjustments::default()).expect("json");
        assert!(!json.contains("straighten"), "{json}");
        let json = serde_json::to_string(&GeometryAdjustments::default().straightened(CANVAS, 1.5))
            .expect("json");
        assert!(json.contains("\"straighten_degrees\":1.5"), "{json}");
    }
}
