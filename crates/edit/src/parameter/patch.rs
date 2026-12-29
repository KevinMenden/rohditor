//! Setting parameters by their stable names, as agents and command plugins do.

use super::Parameter;
use crate::EditRecipe;

/// Why a patch entry was not applied.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PatchRejection {
    /// No parameter has this name.
    UnknownName,
    /// The value is NaN or infinite.
    NotFinite,
}

/// One patch entry that was left out of the recipe.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RejectedPatchEntry {
    pub name: String,
    pub reason: PatchRejection,
}

/// The recipe after a patch, and the entries it left out.
#[derive(Debug, Clone, PartialEq)]
pub struct PatchedRecipe {
    pub recipe: EditRecipe,
    pub rejected: Vec<RejectedPatchEntry>,
}

/// `base` with the values that `source` has for `parameters`; every other value, also in the same
/// **Section**, is kept. `defaults` are the coordinates of a white balance that has none.
#[must_use]
pub fn copy_parameters(
    base: &EditRecipe,
    source: &EditRecipe,
    defaults: &EditRecipe,
    parameters: &[Parameter],
) -> EditRecipe {
    let mut next = base.clone();
    for parameter in parameters {
        parameter.write(&mut next, defaults, parameter.get(source, defaults));
    }
    next
}

/// `recipe` with each named parameter set to its absolute value, clamped to
/// the parameter's range. Entries apply in order, so a later entry for the
/// same parameter wins, and moving one end of a defringe hue range can pull
/// the other along (see [`Parameter::DefringePurpleHueStart`]). An entry with
/// an unknown name or a non-finite value is skipped and reported; the others
/// still apply. The caller owns undo.
#[must_use]
pub fn apply_parameter_patch<'a>(
    recipe: &EditRecipe,
    defaults: &EditRecipe,
    patch: impl IntoIterator<Item = (&'a str, f32)>,
) -> PatchedRecipe {
    let mut next = recipe.clone();
    let mut rejected = Vec::new();
    for (name, value) in patch {
        let reject = |reason| RejectedPatchEntry {
            name: name.to_owned(),
            reason,
        };
        let Some(parameter) = Parameter::from_name(name) else {
            rejected.push(reject(PatchRejection::UnknownName));
            continue;
        };
        if !value.is_finite() {
            rejected.push(reject(PatchRejection::NotFinite));
            continue;
        }
        let range = parameter.range();
        parameter.write(
            &mut next,
            defaults,
            value.clamp(range.minimum, range.maximum),
        );
    }
    PatchedRecipe {
        recipe: next,
        rejected,
    }
}
