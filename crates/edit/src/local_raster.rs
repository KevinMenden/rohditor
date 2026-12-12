//! Raster mask shape: a stored low-resolution alpha map instead of a formula.
//!
//! It is the shape for masks that come from somewhere other than the sliders of a gradient or a
//! brush: an AI subject or sky mask, a refined edge, later a painted-and-saved or imported
//! mask. The recipe only holds the map; `rohditor-mask` samples it.
//!
//! # Coordinates
//!
//! The map covers the whole *developed frame* (see the `local` module docs) and is stretched to
//! it: map column `0` is the left edge of the frame and the last column the right edge, whatever
//! the pixel size of the frame is. A mask therefore survives crop, rotation and different
//! preview or export sizes, like every other shape. Row 0 is the top.
//!
//! # Storage
//!
//! The 8-bit map is embedded in the recipe (and so in the sidecar) as base64, which keeps one
//! file per photo. The bytes are shared (`Arc`), so cloning a recipe for undo or a render does
//! not copy up to a megabyte per mask. The map is capped at [`MAX_RASTER_LONG_EDGE`] on its long
//! edge and a recipe holds at most [`MAX_RASTER_MASKS`] of them, which bounds the sidecar at
//! about 11 MB.

use std::sync::Arc;

use serde::{Deserialize, Serialize};

use crate::EditError;
use crate::local::error;

/// Longest side of a raster mask, in map pixels.
pub const MAX_RASTER_LONG_EDGE: u32 = 1024;
/// Most raster mask components in one recipe.
pub const MAX_RASTER_MASKS: usize = 8;

/// What an AI mask selects, which also picks the model that makes it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AiMaskKind {
    /// The salient subject.
    Subject,
    Sky,
    /// What the user clicked on, found by the interactive segmentation model (object
    /// selection). The clicks are not stored, so it cannot be detected again.
    Object,
}

impl AiMaskKind {
    /// The kinds a model finds on its own, without clicks, in the order a UI lists them.
    pub const DETECTED: [Self; 2] = [Self::Subject, Self::Sky];

    /// The name of the mask, for the layer and its component.
    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::Subject => "Subject",
            Self::Sky => "Sky",
            Self::Object => "Object",
        }
    }
}

/// An 8-bit, single-channel alpha map over the developed frame: 0 is unselected, 255 selected.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RasterMask {
    pub width: u32,
    pub height: u32,
    /// The model that produced the map, so the component can be named and detected again.
    /// `None` for a map that is hand-made or imported.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source: Option<AiMaskKind>,
    /// `width * height` alpha values, row-major from the top-left. Base64 in the sidecar.
    #[serde(with = "base64_bytes")]
    pub alpha: Arc<[u8]>,
}

impl RasterMask {
    /// Builds a mask from row-major alpha values.
    ///
    /// # Errors
    /// [`EditError`] when the dimensions are 0 or too large, or `alpha` has the wrong length.
    pub fn new(width: u32, height: u32, alpha: impl Into<Arc<[u8]>>) -> Result<Self, EditError> {
        let mask = Self {
            width,
            height,
            source: None,
            alpha: alpha.into(),
        };
        mask.validate()?;
        Ok(mask)
    }

    /// The same map, marked as made by the model of `kind`.
    #[must_use]
    pub fn with_source(mut self, kind: AiMaskKind) -> Self {
        self.source = Some(kind);
        self
    }

    pub(crate) fn validate(&self) -> Result<(), EditError> {
        const FIELD: &str = "local.layers.components.shape.raster";
        if self.width == 0 || self.height == 0 {
            return Err(error(FIELD, "the map must be at least 1x1".to_owned()));
        }
        if self.width.max(self.height) > MAX_RASTER_LONG_EDGE {
            return Err(error(
                FIELD,
                format!(
                    "{}x{} exceeds the {MAX_RASTER_LONG_EDGE} pixel limit on the long edge",
                    self.width, self.height
                ),
            ));
        }
        // Both sides are at most 1024, so the product cannot overflow.
        let expected = self.width as usize * self.height as usize;
        if self.alpha.len() != expected {
            return Err(error(
                FIELD,
                format!(
                    "{}x{} needs {expected} bytes, got {}",
                    self.width,
                    self.height,
                    self.alpha.len()
                ),
            ));
        }
        Ok(())
    }
}

/// Serde adapter: a byte slice as one base64 string.
mod base64_bytes {
    use std::sync::Arc;

    use base64::Engine as _;
    use base64::engine::general_purpose::STANDARD;
    use serde::{Deserialize, Deserializer, Serializer};

    use crate::local_raster::MAX_RASTER_LONG_EDGE;

    /// Base64 length of the largest legal map (a square one at the size cap).
    const MAX_ENCODED_BYTES: usize =
        (MAX_RASTER_LONG_EDGE as usize * MAX_RASTER_LONG_EDGE as usize).div_ceil(3) * 4;

    pub(super) fn serialize<S: Serializer>(bytes: &Arc<[u8]>, out: S) -> Result<S::Ok, S::Error> {
        out.serialize_str(&STANDARD.encode(bytes))
    }

    pub(super) fn deserialize<'de, D: Deserializer<'de>>(input: D) -> Result<Arc<[u8]>, D::Error> {
        let text = String::deserialize(input)?;
        // Bound the size before decoding, so a corrupt or hostile sidecar cannot make us
        // allocate the decoded bytes of an arbitrarily long string. `validate` checks the
        // exact size against the dimensions afterwards.
        if text.len() > MAX_ENCODED_BYTES {
            return Err(serde::de::Error::custom(format!(
                "mask data is {} bytes of base64, at most {MAX_ENCODED_BYTES} are allowed",
                text.len()
            )));
        }
        STANDARD
            .decode(text)
            .map(Arc::from)
            .map_err(|error| serde::de::Error::custom(format!("invalid base64 mask data: {error}")))
    }
}

#[cfg(test)]
mod tests {
    use base64::Engine as _;
    use base64::engine::general_purpose::STANDARD;

    use super::*;

    /// 3x2, every value different so a transposed or flipped read is noticed.
    fn asymmetric() -> RasterMask {
        RasterMask::new(3, 2, vec![0, 50, 100, 150, 200, 255]).expect("test fixture")
    }

    #[test]
    fn json_round_trip_keeps_dimensions_and_values() {
        let mask = asymmetric();
        let json = serde_json::to_string(&mask).expect("serialize");
        // Base64 of the six bytes, not an array of numbers.
        assert!(json.contains(&format!(
            "\"alpha\":\"{}\"",
            STANDARD.encode([0, 50, 100, 150, 200, 255])
        )));
        let back: RasterMask = serde_json::from_str(&json).expect("deserialize");
        assert_eq!(back, mask);
    }

    #[test]
    fn the_source_round_trips_and_is_omitted_when_unknown() {
        let json = serde_json::to_string(&asymmetric()).expect("serialize");
        assert!(!json.contains("source"), "{json}");

        let sky = asymmetric().with_source(AiMaskKind::Sky);
        let json = serde_json::to_string(&sky).expect("serialize");
        assert!(json.contains(r#""source":"sky""#), "{json}");
        let back: RasterMask = serde_json::from_str(&json).expect("deserialize");
        assert_eq!(back.source, Some(AiMaskKind::Sky));
        assert_eq!(back, sky);
    }

    #[test]
    fn a_sidecar_from_before_the_source_field_still_loads() {
        let old = r#"{"width":3,"height":2,"alpha":"ADJklsj/"}"#;
        let mask: RasterMask = serde_json::from_str(old).expect("old sidecar");
        assert_eq!(mask.source, None);
        assert_eq!(mask.alpha.len(), 6);
    }

    #[test]
    fn kinds_have_their_user_facing_names() {
        assert_eq!(AiMaskKind::Subject.label(), "Subject");
        assert_eq!(AiMaskKind::Sky.label(), "Sky");
        assert_eq!(AiMaskKind::Object.label(), "Object");
    }

    #[test]
    fn rejects_empty_oversized_and_mismatched_maps() {
        assert!(RasterMask::new(0, 4, vec![]).is_err());
        assert!(RasterMask::new(4, 0, vec![]).is_err());
        assert!(RasterMask::new(MAX_RASTER_LONG_EDGE + 1, 1, vec![0; 1025]).is_err());
        assert!(RasterMask::new(MAX_RASTER_LONG_EDGE, 1, vec![0; 1024]).is_ok());
        assert!(RasterMask::new(3, 2, vec![0; 5]).is_err());
        assert!(RasterMask::new(3, 2, vec![0; 7]).is_err());
    }

    #[test]
    fn oversized_data_is_rejected_before_decoding() {
        let huge = "A".repeat(1_398_104 + 4);
        let json = format!(r#"{{"width":1,"height":1,"alpha":"{huge}"}}"#);
        let error = serde_json::from_str::<RasterMask>(&json).expect_err("too long");
        assert!(error.to_string().contains("at most"), "{error}");
        // The largest legal map still fits.
        let largest = RasterMask::new(1024, 1024, vec![7; 1024 * 1024]).expect("fixture");
        let json = serde_json::to_string(&largest).expect("serialize");
        assert_eq!(
            serde_json::from_str::<RasterMask>(&json).expect("fits"),
            largest
        );
    }

    #[test]
    fn corrupt_base64_is_a_deserialization_error() {
        let corrupt = r#"{"width":3,"height":2,"alpha":"not base64!!"}"#;
        let error = serde_json::from_str::<RasterMask>(corrupt).expect_err("corrupt data");
        assert!(error.to_string().contains("base64"), "{error}");
    }
}
