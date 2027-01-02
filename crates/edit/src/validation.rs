//! Shared recipe ranges and schema validation primitives.

use thiserror::Error;

use crate::STRAIGHTEN_LIMIT_DEGREES;

/// Validation errors for serialized, non-destructive edit recipes.
#[derive(Debug, Error, PartialEq, Eq)]
#[error("invalid edit recipe field {field}: {reason}")]
pub struct EditError {
    pub field: &'static str,
    pub reason: String,
}

/// Schema version of the current non-destructive edit recipe.
pub const EDIT_RECIPE_SCHEMA_VERSION: u32 = 34;

/// Longest name of an installed file in bytes; the limit of file names, which most come from.
pub(crate) const MAX_NAME_BYTES: usize = 255;
/// Hexadecimal digits of a SHA-256.
pub(crate) const HASH_LEN: usize = 64;

/// Check the name of an installed file (a LUT, a neural model) that an edit refers to.
pub(crate) fn check_name(field: &'static str, name: &str) -> Result<(), EditError> {
    if name.is_empty() || name.len() > MAX_NAME_BYTES {
        return Err(EditError {
            field,
            reason: format!("must be 1 to {MAX_NAME_BYTES} bytes long"),
        });
    }
    Ok(())
}

/// Check the SHA-256 that finds such a file.
pub(crate) fn check_content_hash(field: &'static str, hash: &str) -> Result<(), EditError> {
    let is_digit = |byte: u8| matches!(byte, b'0'..=b'9' | b'a'..=b'f');
    if hash.len() != HASH_LEN || !hash.bytes().all(is_digit) {
        return Err(EditError {
            field,
            reason: format!("must be {HASH_LEN} lowercase hexadecimal digits"),
        });
    }
    Ok(())
}

/// Inclusive range and neutral value for one adjustment parameter.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ParameterRange {
    pub minimum: f32,
    pub maximum: f32,
    pub neutral: f32,
}

impl ParameterRange {
    #[must_use]
    pub fn contains(self, value: f32) -> bool {
        value.is_finite() && value >= self.minimum && value <= self.maximum
    }

    /// Reject a non-finite or out-of-range value with an [`EditError`] naming `field`.
    pub fn check(self, field: &'static str, value: f32) -> Result<(), EditError> {
        if self.contains(value) {
            Ok(())
        } else {
            Err(EditError {
                field,
                reason: format!(
                    "{value} is outside the inclusive range {}..={}",
                    self.minimum, self.maximum
                ),
            })
        }
    }
}

/// The straighten slider: ±[`STRAIGHTEN_LIMIT_DEGREES`].
pub const STRAIGHTEN_RANGE: ParameterRange = ParameterRange {
    minimum: -(STRAIGHTEN_LIMIT_DEGREES as f32),
    maximum: STRAIGHTEN_LIMIT_DEGREES as f32,
    neutral: 0.0,
};

/// Each keystone amount, shown as -100 to 100.
pub const KEYSTONE_RANGE: ParameterRange = ParameterRange {
    minimum: -1.0,
    maximum: 1.0,
    neutral: 0.0,
};

pub const EXPOSURE_EV_RANGE: ParameterRange = ParameterRange {
    minimum: -5.0,
    maximum: 5.0,
    neutral: 0.0,
};
pub const CONTRAST_RANGE: ParameterRange = ParameterRange {
    minimum: -1.0,
    maximum: 1.0,
    neutral: 0.0,
};
pub const SATURATION_RANGE: ParameterRange = ParameterRange {
    minimum: 0.0,
    maximum: 2.0,
    neutral: 1.0,
};
pub const HIGHLIGHTS_RANGE: ParameterRange = ParameterRange {
    minimum: -1.0,
    maximum: 1.0,
    neutral: 0.0,
};
pub const SHADOWS_RANGE: ParameterRange = ParameterRange {
    minimum: -1.0,
    maximum: 1.0,
    neutral: 0.0,
};
pub const WHITES_RANGE: ParameterRange = ParameterRange {
    minimum: -1.0,
    maximum: 1.0,
    neutral: 0.0,
};
pub const BLACKS_RANGE: ParameterRange = ParameterRange {
    minimum: -1.0,
    maximum: 1.0,
    neutral: 0.0,
};
pub const VIBRANCE_RANGE: ParameterRange = ParameterRange {
    minimum: -1.0,
    maximum: 1.0,
    neutral: 0.0,
};
pub const WHITE_BALANCE_MULTIPLIER_RANGE: ParameterRange = ParameterRange {
    minimum: 0.25,
    maximum: 4.0,
    neutral: 1.0,
};
pub const TEMPERATURE_RANGE: ParameterRange = ParameterRange {
    minimum: 2_000.0,
    maximum: 25_000.0,
    neutral: 6_500.0,
};
pub const TINT_RANGE: ParameterRange = ParameterRange {
    minimum: -1.0,
    maximum: 1.0,
    neutral: 0.0,
};
pub const HIGHLIGHT_THRESHOLD_RANGE: ParameterRange = ParameterRange {
    minimum: 0.5,
    maximum: 1.5,
    neutral: 1.0,
};
pub const HSL_HUE_RANGE: ParameterRange = ParameterRange {
    minimum: -1.0,
    maximum: 1.0,
    neutral: 0.0,
};
pub const HSL_SATURATION_RANGE: ParameterRange = ParameterRange {
    minimum: -1.0,
    maximum: 1.0,
    neutral: 0.0,
};
pub const HSL_LUMINANCE_RANGE: ParameterRange = ParameterRange {
    minimum: -1.0,
    maximum: 1.0,
    neutral: 0.0,
};
/// How much of a LUT is mixed in. The neutral amount is the one a newly chosen LUT gets.
pub const LUT_AMOUNT_RANGE: ParameterRange = ParameterRange {
    minimum: 0.0,
    maximum: 1.0,
    neutral: 1.0,
};
/// Each amount of the black and white mixer.
pub const BLACK_AND_WHITE_MIX_RANGE: ParameterRange = ParameterRange {
    minimum: -1.0,
    maximum: 1.0,
    neutral: 0.0,
};
pub const COLOR_GRADING_RANGE: ParameterRange = ParameterRange {
    minimum: -1.0,
    maximum: 1.0,
    neutral: 0.0,
};
