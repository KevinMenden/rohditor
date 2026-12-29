//! Three-way merge of recipes, for a photo that was edited on two devices while they were offline.
//!
//! Both edits are compared with the recipe they started from (the base). Each top-level field of
//! [`EditRecipe`] merges as a whole: one that only one side changed comes from that side, and one
//! that both changed differently is a conflict, which the preferred side wins. The exception is
//! `local`, whose mask layers merge one by one; see [`layers`].

mod layers;
#[cfg(test)]
mod tests;

use crate::{EditError, EditRecipe};

/// One of the two edits being merged.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MergeSide {
    Local,
    Remote,
}

/// Something both sides changed differently, so that only the preferred side's version was kept.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MergeConflict {
    /// A top-level field of the recipe, by name. `local` appears here only when the merged mask
    /// layers would exceed the limits of a recipe, and the preferred side's were kept instead.
    Field(&'static str),
    /// The mask layer with this id, which one of the sides may have deleted.
    MaskLayer(u32),
    /// The order of the mask layers.
    MaskLayerOrder,
}

/// The result of [`merge_recipes`].
#[derive(Debug, Clone, PartialEq)]
pub struct Merged {
    pub recipe: EditRecipe,
    /// Empty when `recipe` holds the edits of both sides.
    pub conflicts: Vec<MergeConflict>,
    /// The recipe of the side that was not preferred, unchanged. With conflicts, some of its edits
    /// are only here, so the caller can keep it as a conflict copy.
    pub losing: EditRecipe,
}

/// Merge two edits of the recipe `base`. `prefer` wins the conflicts; swapping the sides together
/// with `prefer` gives the same result.
///
/// All three recipes must be valid, which includes being at the current schema version (loading a
/// recipe migrates it). The merged recipe is then valid too.
pub fn merge_recipes(
    base: &EditRecipe,
    local: &EditRecipe,
    remote: &EditRecipe,
    prefer: MergeSide,
) -> Result<Merged, EditError> {
    for recipe in [base, local, remote] {
        recipe.validate()?;
    }
    let (preferred, other) = match prefer {
        MergeSide::Local => (local, remote),
        MergeSide::Remote => (remote, local),
    };

    let mut conflicts = Vec::new();
    macro_rules! merge_field {
        ($field:ident) => {{
            let (value, conflict) = pick(&base.$field, &preferred.$field, &other.$field);
            if conflict {
                conflicts.push(MergeConflict::Field(stringify!($field)));
            }
            value.clone()
        }};
    }
    // No `..`: a new recipe field must be merged here to compile.
    let mut recipe = EditRecipe {
        schema_version: base.schema_version,
        raw: merge_field!(raw),
        demosaic: merge_field!(demosaic),
        optics: merge_field!(optics),
        rendering: merge_field!(rendering),
        false_color: merge_field!(false_color),
        noise_reduction: merge_field!(noise_reduction),
        capture_sharpening: merge_field!(capture_sharpening),
        defringe: merge_field!(defringe),
        // Spots have no ids to match them by, so they merge as one list.
        retouch: merge_field!(retouch),
        light: merge_field!(light),
        color: merge_field!(color),
        lut: merge_field!(lut),
        presence: merge_field!(presence),
        effects: merge_field!(effects),
        geometry: merge_field!(geometry),
        local: preferred.local.clone(),
        plugins: merge_field!(plugins),
    };

    let (layers, layer_conflicts) = layers::merge(&base.local, &preferred.local, &other.local);
    if layers.validate().is_ok() {
        recipe.local = layers;
        conflicts.extend(layer_conflicts);
    } else {
        // Each side is valid, but together they have too many layers, brush points or the like.
        conflicts.push(MergeConflict::Field("local"));
    }

    Ok(Merged {
        recipe,
        conflicts,
        losing: other.clone(),
    })
}

/// The merged value, and whether both sides changed it differently.
fn pick<'a, T: PartialEq>(base: &'a T, preferred: &'a T, other: &'a T) -> (&'a T, bool) {
    if preferred == base {
        (other, false)
    } else {
        (preferred, other != base && other != preferred)
    }
}
