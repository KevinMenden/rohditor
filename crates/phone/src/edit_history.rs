//! The edit of the open photo with its undo and redo steps.
//!
//! The desktop's edit session lives in `rohditor-engine`, which the phone app cannot use because
//! it depends on the RAW crates. That one also handles labels, comparisons and derived camera
//! looks, none of which the phone has, so this is only the history itself.

use std::mem;

use rohditor_edit::EditRecipe;

/// Undo steps kept; older ones are forgotten.
const MAX_STEPS: usize = 100;

#[derive(Debug)]
pub(crate) struct EditHistory {
    recipe: EditRecipe,
    /// The recipe before the drag of the dial in progress, which is one undo step however many values
    /// it passes.
    before_drag: Option<EditRecipe>,
    undo: Vec<EditRecipe>,
    redo: Vec<EditRecipe>,
}

impl EditHistory {
    pub(crate) const fn new(recipe: EditRecipe) -> Self {
        Self {
            recipe,
            before_drag: None,
            undo: Vec::new(),
            redo: Vec::new(),
        }
    }

    pub(crate) const fn recipe(&self) -> &EditRecipe {
        &self.recipe
    }

    /// The recipe that the drag in progress started from, or else the current one.
    pub(crate) fn before_drag(&self) -> &EditRecipe {
        self.before_drag.as_ref().unwrap_or(&self.recipe)
    }

    /// Show `next` as part of a drag, which [`Self::finish_drag`] ends.
    pub(crate) fn drag(&mut self, next: EditRecipe) {
        let previous = mem::replace(&mut self.recipe, next);
        self.before_drag.get_or_insert(previous);
    }

    /// Make the drag in progress, if any, one undo step.
    pub(crate) fn finish_drag(&mut self) {
        let Some(before) = self.before_drag.take() else {
            return;
        };
        if before == self.recipe {
            return;
        }
        if self.undo.len() == MAX_STEPS {
            self.undo.remove(0);
        }
        self.undo.push(before);
        self.redo.clear();
    }

    /// Change the recipe to `next` as one undo step.
    pub(crate) fn set(&mut self, next: EditRecipe) {
        self.finish_drag();
        self.drag(next);
        self.finish_drag();
    }

    pub(crate) const fn can_undo(&self) -> bool {
        !self.undo.is_empty()
    }

    pub(crate) const fn can_redo(&self) -> bool {
        !self.redo.is_empty()
    }

    pub(crate) fn undo(&mut self) {
        self.finish_drag();
        if let Some(previous) = self.undo.pop() {
            self.redo.push(mem::replace(&mut self.recipe, previous));
        }
    }

    pub(crate) fn redo(&mut self) {
        self.finish_drag();
        if let Some(next) = self.redo.pop() {
            self.undo.push(mem::replace(&mut self.recipe, next));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn exposed(exposure_ev: f32) -> EditRecipe {
        let mut recipe = EditRecipe::default();
        recipe.light.exposure_ev = exposure_ev;
        recipe
    }

    #[test]
    fn a_drag_is_one_step_and_a_new_change_forgets_what_was_undone() {
        let mut history = EditHistory::new(exposed(0.0));
        for step in 1..=5 {
            history.drag(exposed(step as f32));
        }
        history.finish_drag();
        history.set(exposed(-1.0));
        history.undo();
        assert_eq!(history.recipe(), &exposed(5.0));
        history.undo();
        assert_eq!(history.recipe(), &exposed(0.0));
        assert!(!history.can_undo());
        history.undo();
        history.redo();
        assert_eq!(history.recipe(), &exposed(5.0));
        assert!(history.can_redo());

        history.set(exposed(2.0));
        assert!(!history.can_redo());
        history.undo();
        assert_eq!(history.recipe(), &exposed(5.0));
    }

    #[test]
    fn a_drag_back_to_its_start_is_no_step() {
        let mut history = EditHistory::new(exposed(1.0));
        history.set(exposed(2.0));
        history.undo();
        history.drag(exposed(3.0));
        history.drag(exposed(1.0));
        history.finish_drag();
        assert!(!history.can_undo());
        assert!(history.can_redo(), "nothing changed, so redo stays");
    }

    #[test]
    fn only_the_latest_steps_are_kept() {
        let mut history = EditHistory::new(exposed(0.0));
        for step in 1..=MAX_STEPS + 5 {
            history.set(exposed(step as f32));
        }
        while history.can_undo() {
            history.undo();
        }
        assert_eq!(history.recipe(), &exposed(5.0));
    }
}
