//! Changes to the list of **Plugin edits** in a recipe: add, change, move and remove.
//!
//! Pure functions that return the new recipe. An instance id that the recipe does not have
//! changes nothing.

use std::collections::BTreeSet;

use crate::plugin_edit::MAX_ID_LEN;
use crate::{EditRecipe, PluginEdit};

/// Which neighbor a plugin edit changes places with in the execution order.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PluginMove {
    Earlier,
    Later,
}

/// `recipe` with `edit` running after its other plugin edits. The edit gets an instance id of its
/// own, made from the contribution: the first use of an adjustment has the same id in every
/// photo, so presets and pasted settings blend with it.
#[must_use]
pub fn add_plugin_edit(recipe: &EditRecipe, mut edit: PluginEdit) -> EditRecipe {
    edit.instance_id = free_instance_id(recipe, &edit.contribution);
    let mut next = recipe.clone();
    next.plugins.push(edit);
    next
}

/// `recipe` with `change` made to one plugin edit.
#[must_use]
pub fn change_plugin_edit(
    recipe: &EditRecipe,
    instance_id: &str,
    change: impl FnOnce(&mut PluginEdit),
) -> EditRecipe {
    let mut next = recipe.clone();
    if let Some(index) = position(recipe, instance_id) {
        change(&mut next.plugins[index]);
    }
    next
}

/// `recipe` with one plugin edit running one place earlier or later, if there is one.
#[must_use]
pub fn move_plugin_edit(recipe: &EditRecipe, instance_id: &str, to: PluginMove) -> EditRecipe {
    let mut next = recipe.clone();
    if let Some(index) = position(recipe, instance_id) {
        let neighbor = match to {
            PluginMove::Earlier => index.checked_sub(1),
            PluginMove::Later => Some(index + 1).filter(|next| *next < recipe.plugins.len()),
        };
        if let Some(neighbor) = neighbor {
            next.plugins.swap(index, neighbor);
        }
    }
    next
}

/// `recipe` without one plugin edit.
#[must_use]
pub fn remove_plugin_edit(recipe: &EditRecipe, instance_id: &str) -> EditRecipe {
    let mut next = recipe.clone();
    next.plugins.retain(|edit| edit.instance_id != instance_id);
    next
}

fn position(recipe: &EditRecipe, instance_id: &str) -> Option<usize> {
    let mut edits = recipe.plugins.iter();
    edits.position(|edit| edit.instance_id == instance_id)
}

/// `contribution`, or with the first free number from 2 behind it.
fn free_instance_id(recipe: &EditRecipe, contribution: &str) -> String {
    let edits = recipe.plugins.iter();
    let used: BTreeSet<_> = edits.map(|edit| edit.instance_id.as_str()).collect();
    if !used.contains(contribution) {
        return contribution.to_owned();
    }
    let mut number = 2_usize;
    loop {
        let suffix = format!("-{number}");
        // Ids are ASCII.
        let stem = contribution.chars().take(MAX_ID_LEN - suffix.len());
        let id = stem.chain(suffix.chars()).collect::<String>();
        if !used.contains(id.as_str()) {
            return id;
        }
        number += 1;
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use super::*;

    fn edit(contribution: &str) -> PluginEdit {
        PluginEdit {
            instance_id: String::new(),
            plugin_id: "bw.mixer".to_owned(),
            contribution: contribution.to_owned(),
            plugin_version: "1.0".to_owned(),
            enabled: true,
            params: BTreeMap::new(),
        }
    }

    fn with(contributions: &[&str]) -> EditRecipe {
        let start = EditRecipe::default();
        contributions.iter().fold(start, |recipe, contribution| {
            add_plugin_edit(&recipe, edit(contribution))
        })
    }

    fn ids(recipe: &EditRecipe) -> Vec<&str> {
        let edits = recipe.plugins.iter();
        edits.map(|edit| edit.instance_id.as_str()).collect()
    }

    #[test]
    fn added_edits_run_last_and_get_ids_of_their_own() {
        let recipe = with(&["mixer", "glow", "mixer", "mixer"]);
        assert_eq!(ids(&recipe), ["mixer", "glow", "mixer-2", "mixer-3"]);
        // A freed id is used again.
        let recipe = remove_plugin_edit(&recipe, "mixer-2");
        let recipe = add_plugin_edit(&recipe, edit("mixer"));
        assert_eq!(ids(&recipe), ["mixer", "glow", "mixer-3", "mixer-2"]);

        let longest = "m".repeat(MAX_ID_LEN);
        let recipe = with(&[&longest, &longest]);
        assert!(recipe.validate().is_ok(), "{:?}", ids(&recipe));
    }

    #[test]
    fn edits_move_between_the_ends_of_the_list() {
        let recipe = with(&["a", "b", "c"]);
        let moved = |id, to| move_plugin_edit(&recipe, id, to);
        assert_eq!(ids(&moved("c", PluginMove::Earlier)), ["a", "c", "b"]);
        assert_eq!(ids(&moved("a", PluginMove::Later)), ["b", "a", "c"]);
        assert_eq!(moved("a", PluginMove::Earlier), recipe);
        assert_eq!(moved("c", PluginMove::Later), recipe);
        assert_eq!(moved("missing", PluginMove::Later), recipe);
    }

    #[test]
    fn only_the_named_edit_changes() {
        let recipe = with(&["a", "b"]);
        let next = change_plugin_edit(&recipe, "b", |edit| edit.enabled = false);
        assert!(next.plugins[0].enabled && !next.plugins[1].enabled);
        let missing = change_plugin_edit(&recipe, "c", |edit| edit.enabled = false);
        assert_eq!(missing, recipe);
        assert_eq!(ids(&remove_plugin_edit(&recipe, "a")), ["b"]);
        assert_eq!(remove_plugin_edit(&recipe, "c"), recipe);
    }
}
