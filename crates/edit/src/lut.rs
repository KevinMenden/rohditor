//! The 3D LUT chosen in the recipe.
//!
//! The recipe names the LUT and how much of it to mix in, but does not hold its table, which can
//! take several megabytes. The app runtime finds the installed file by the hash of its contents,
//! so renaming the file changes nothing. An entry whose file is not installed is kept as it is.

use serde::{Deserialize, Serialize};

use crate::{EditError, LUT_AMOUNT_RANGE};

/// Longest name in bytes; the limit of file names, which the names come from.
const MAX_NAME_BYTES: usize = 255;
/// Hexadecimal digits of a SHA-256.
const HASH_LEN: usize = 64;

/// One LUT and its amount. See the module documentation.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct LutLook {
    /// What the LUT was called when it was chosen, to show it also where it is not installed.
    pub name: String,
    /// SHA-256 of the `.cube` file, in lowercase hexadecimal.
    pub content_hash: String,
    /// From 0 (the photo without the LUT) to 1 (only the LUT's colors).
    pub amount: f32,
}

impl LutLook {
    /// Whether the LUT changes the picture, provided it is installed.
    #[must_use]
    pub fn is_active(&self) -> bool {
        self.amount > 0.0
    }

    pub(crate) fn validate(&self) -> Result<(), EditError> {
        if self.name.is_empty() || self.name.len() > MAX_NAME_BYTES {
            return Err(EditError {
                field: "lut.name",
                reason: format!("must be 1 to {MAX_NAME_BYTES} bytes long"),
            });
        }
        let is_digit = |byte: u8| matches!(byte, b'0'..=b'9' | b'a'..=b'f');
        if self.content_hash.len() != HASH_LEN || !self.content_hash.bytes().all(is_digit) {
            return Err(EditError {
                field: "lut.content_hash",
                reason: format!("must be {HASH_LEN} lowercase hexadecimal digits"),
            });
        }
        LUT_AMOUNT_RANGE.check("lut.amount", self.amount)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{EDIT_RECIPE_SCHEMA_VERSION, EditRecipe, RecipeSection, blend_sections};

    fn look(digit: &str, amount: f32) -> LutLook {
        LutLook {
            name: format!("Look {digit}"),
            content_hash: digit.repeat(HASH_LEN),
            amount,
        }
    }

    fn recipe(lut: Option<LutLook>) -> EditRecipe {
        EditRecipe {
            lut,
            ..EditRecipe::default()
        }
    }

    #[test]
    fn a_lut_survives_a_round_trip_and_older_recipes_have_none() {
        let recipe = recipe(Some(look("a", 0.4)));
        let json = serde_json::to_string(&recipe).expect("serialize");
        assert_eq!(
            serde_json::from_str::<EditRecipe>(&json).expect("deserialize"),
            recipe
        );
        let older = r#"{"schema_version": 30, "light": {}, "color": {}, "geometry": {}}"#;
        let older: EditRecipe = serde_json::from_str(older).expect("previous schema");
        assert_eq!(older.schema_version, EDIT_RECIPE_SCHEMA_VERSION);
        assert_eq!(older.lut, None);
    }

    #[test]
    fn names_hashes_and_amounts_are_checked() {
        type Change = fn(&mut LutLook);
        let cases: [(&str, Change); 7] = [
            ("lut.name", |lut| lut.name.clear()),
            ("lut.name", |lut| lut.name = "x".repeat(MAX_NAME_BYTES + 1)),
            ("lut.content_hash", |lut| lut.content_hash.truncate(63)),
            ("lut.content_hash", |lut| {
                lut.content_hash = "A".repeat(HASH_LEN);
            }),
            ("lut.amount", |lut| lut.amount = -0.1),
            ("lut.amount", |lut| lut.amount = 1.1),
            ("lut.amount", |lut| lut.amount = f32::NAN),
        ];
        for (field, change) in cases {
            let mut lut = look("a", 1.0);
            change(&mut lut);
            let error = recipe(Some(lut)).validate().expect_err(field);
            assert_eq!(error.field, field);
        }
    }

    #[test]
    fn a_blend_moves_the_amount_and_switches_between_different_luts() {
        let blend = |base: &Option<LutLook>, preset: &Option<LutLook>, amount| {
            let (base, preset) = (recipe(base.clone()), recipe(preset.clone()));
            blend_sections(&base, &preset, &[RecipeSection::Lut], amount).lut
        };
        let (none, a, b) = (None, Some(look("a", 0.8)), Some(look("b", 0.4)));
        for (base, preset) in [(&none, &a), (&a, &none), (&a, &b), (&none, &none)] {
            assert_eq!(blend(base, preset, 0.0), *base);
            assert_eq!(blend(base, preset, 1.0), *preset);
        }
        assert_eq!(blend(&none, &a, 0.25), Some(look("a", 0.2)));
        assert_eq!(blend(&a, &none, 0.5), Some(look("a", 0.4)));
        assert_eq!(
            blend(&Some(look("a", 0.4)), &a, 0.5).map(|lut| lut.amount),
            Some(0.6)
        );
        assert_eq!(blend(&a, &b, 0.4), a);
        assert_eq!(blend(&a, &b, 0.6), b);
    }
}
