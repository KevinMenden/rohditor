use std::collections::VecDeque;

use rohditor_edit::EditRecipe;

const HISTORY_LIMIT: usize = 100;

/// Which of a document's preview streams a request belongs to. Each lane has
/// its own revisions and sequence, so a result can only answer its own lane.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash)]
pub enum PreviewLane {
    /// The document's current edit.
    #[default]
    Edited,
    /// The before of a before/after comparison.
    Comparison,
}

impl PreviewLane {
    pub const ALL: [Self; 2] = [Self::Edited, Self::Comparison];

    /// Position in per-lane arrays.
    pub const fn index(self) -> usize {
        match self {
            Self::Edited => 0,
            Self::Comparison => 1,
        }
    }
}

/// Identity attached to every asynchronous preview request and result.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PreviewTicket {
    pub document_id: u64,
    pub lane: PreviewLane,
    /// The revision of the lane's recipe: the edit session's revision for
    /// [`PreviewLane::Edited`], the comparison's own count otherwise.
    pub revision: u64,
    /// Monotonic presentation identity. A request without the crop may
    /// share a recipe revision with a committed fit request, so revision alone
    /// is not sufficient to reject stale results.
    pub sequence: u64,
}

impl PreviewTicket {
    /// A ticket of the document's edited lane.
    pub const fn edited(document_id: u64, revision: u64, sequence: u64) -> Self {
        Self {
            document_id,
            lane: PreviewLane::Edited,
            revision,
            sequence,
        }
    }

    pub fn is_current(
        self,
        document_id: u64,
        lane: PreviewLane,
        revision: u64,
        sequence: u64,
    ) -> bool {
        self.document_id == document_id
            && self.lane == lane
            && self.revision == revision
            && self.sequence == sequence
    }
}

/// The presentation expected by the viewport for its current preview ticket.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum PreviewIntent {
    #[default]
    CommittedFit,
    SourceScale,
}

#[derive(Debug, Clone)]
struct Gesture {
    before: EditRecipe,
    changed: bool,
}

#[derive(Debug, Clone)]
struct HistoryEntry {
    recipe: EditRecipe,
    label: Option<String>,
}

/// Current recipe plus bounded, in-memory undo/redo history.
#[derive(Debug, Clone, Default)]
pub struct EditSession {
    recipe: EditRecipe,
    saved_recipe: EditRecipe,
    /// The recipe the photo was opened with. Unlike `saved_recipe`, an autosave
    /// does not move it, so a before/after comparison can show the photo as it
    /// was when the session began.
    opened_recipe: EditRecipe,
    revision: u64,
    undo: VecDeque<HistoryEntry>,
    redo: VecDeque<HistoryEntry>,
    gesture: Option<Gesture>,
}

impl EditSession {
    pub fn from_saved(recipe: EditRecipe) -> Self {
        Self {
            saved_recipe: recipe.clone(),
            opened_recipe: recipe.clone(),
            recipe,
            ..Self::default()
        }
    }

    /// The recipe the photo was opened with, followed by derived data (see
    /// [`Self::apply_derived`]) but never by the user's edits.
    pub const fn opened_recipe(&self) -> &EditRecipe {
        &self.opened_recipe
    }

    pub const fn recipe(&self) -> &EditRecipe {
        &self.recipe
    }

    pub const fn revision(&self) -> u64 {
        self.revision
    }

    pub fn is_dirty(&self) -> bool {
        self.recipe != self.saved_recipe
    }

    /// The current recipe could not be saved: `on_disk` is what the sidecar still has.
    pub fn mark_unsaved(&mut self, on_disk: EditRecipe) {
        self.saved_recipe = on_disk;
    }

    /// Mark a background save clean only when it wrote this exact revision.
    /// A completion for an older snapshot must not hide newer edits.
    pub fn mark_saved_if_current(&mut self, revision: u64, recipe: &EditRecipe) -> bool {
        if self.revision != revision || self.recipe != *recipe {
            return false;
        }
        self.saved_recipe = recipe.clone();
        true
    }

    pub const fn gesture_active(&self) -> bool {
        self.gesture.is_some()
    }

    /// The recipe as it was before the gesture in progress, if there is one: a change that
    /// depends on where the gesture started (such as straightening, which shrinks the crop)
    /// starts from here at every step.
    pub fn gesture_baseline(&self) -> Option<&EditRecipe> {
        self.gesture.as_ref().map(|gesture| &gesture.before)
    }

    pub fn begin_gesture(&mut self) {
        if self.gesture.is_none() {
            self.gesture = Some(Gesture {
                before: self.recipe.clone(),
                changed: false,
            });
        }
    }

    /// Install an intermediate slider value. Every installed value receives a
    /// revision, while the whole drag becomes one undo command.
    pub fn set_during_gesture(&mut self, next: EditRecipe) -> bool {
        if next == self.recipe {
            return false;
        }
        if next.validate().is_err() {
            return false;
        }
        self.begin_gesture();
        if let Some(gesture) = self.gesture.as_mut()
            && !gesture.changed
        {
            self.redo.clear();
            gesture.changed = true;
        }
        self.recipe = next;
        self.advance_revision();
        true
    }

    pub fn finish_gesture(&mut self) {
        let Some(gesture) = self.gesture.take() else {
            return;
        };
        if gesture.changed && gesture.before != self.recipe {
            push_bounded(
                &mut self.undo,
                HistoryEntry {
                    recipe: gesture.before,
                    label: None,
                },
            );
        }
    }

    pub fn set_discrete(&mut self, next: EditRecipe) -> bool {
        self.set_discrete_with_label(next, None)
    }

    /// Install a discrete recipe change as a single undo step with a human-readable label.
    pub fn set_discrete_labelled(&mut self, next: EditRecipe, label: impl Into<String>) -> bool {
        self.set_discrete_with_label(next, Some(label.into()))
    }

    fn set_discrete_with_label(&mut self, next: EditRecipe, label: Option<String>) -> bool {
        self.finish_gesture();
        if next == self.recipe {
            return false;
        }
        if next.validate().is_err() {
            return false;
        }
        push_bounded(
            &mut self.undo,
            HistoryEntry {
                recipe: self.recipe.clone(),
                label,
            },
        );
        self.redo.clear();
        self.recipe = next;
        self.advance_revision();
        true
    }

    /// Apply a change that is derived from the current recipe rather than made
    /// by the user, such as a fitted camera look. It advances the revision (so
    /// previews refresh) but stays out of the undo history: undo reverts the
    /// user's action, and the derived data follows it. A document with no user
    /// edits stays clean, so merely opening a photo never creates a sidecar.
    pub fn apply_derived(&mut self, update: impl FnOnce(&mut EditRecipe)) -> bool {
        let mut next = self.recipe.clone();
        update(&mut next);
        if next == self.recipe || next.validate().is_err() {
            return false;
        }
        if !self.is_dirty() {
            self.saved_recipe = next.clone();
        }
        // Derived data belongs to the photo as opened, as long as it still is.
        if self.recipe == self.opened_recipe {
            self.opened_recipe = next.clone();
        }
        self.recipe = next;
        self.advance_revision();
        true
    }

    /// As [`Self::apply_derived`], for data that does not depend on the edits: the
    /// recipes to undo and redo to get it too.
    pub fn apply_derived_throughout(&mut self, update: impl Fn(&mut EditRecipe)) -> bool {
        self.undo
            .iter_mut()
            .chain(&mut self.redo)
            .for_each(|entry| update(&mut entry.recipe));
        update(&mut self.opened_recipe);
        self.apply_derived(update)
    }

    /// Take over the recipe that somebody else saved in the sidecar: one undo step, and the new
    /// saved recipe. Returns whether the current recipe changed.
    pub fn load_saved(&mut self, recipe: EditRecipe) -> bool {
        if recipe.validate().is_err() {
            return false;
        }
        let changed = self.set_discrete(recipe.clone());
        self.saved_recipe = recipe;
        changed
    }

    pub fn reset_to(&mut self, recipe: EditRecipe) -> bool {
        self.set_discrete(recipe)
    }

    /// Replace the untouched initial recipe after RAW metadata establishes
    /// camera-specific defaults. This becomes the clean saved baseline and is
    /// deliberately absent from undo history.
    pub fn replace_clean_baseline(&mut self, recipe: EditRecipe) -> bool {
        if recipe.validate().is_err() || self.is_dirty() {
            return false;
        }
        self.opened_recipe = recipe.clone();
        if recipe == self.recipe {
            self.saved_recipe = recipe;
            return false;
        }
        self.recipe = recipe.clone();
        self.saved_recipe = recipe;
        self.undo.clear();
        self.redo.clear();
        self.gesture = None;
        self.advance_revision();
        true
    }

    pub fn can_undo(&self) -> bool {
        !self.undo.is_empty() || self.gesture.is_some()
    }

    pub fn can_redo(&self) -> bool {
        !self.redo.is_empty()
    }

    /// Label of the next undo step, if it was recorded with one (e.g. an agent edit).
    pub fn undo_label(&self) -> Option<&str> {
        self.undo.back().and_then(|entry| entry.label.as_deref())
    }

    /// Label of the next redo step, if it was recorded with one.
    pub fn redo_label(&self) -> Option<&str> {
        self.redo.back().and_then(|entry| entry.label.as_deref())
    }

    pub fn undo(&mut self) -> bool {
        self.finish_gesture();
        let Some(previous) = self.undo.pop_back() else {
            return false;
        };
        push_bounded(
            &mut self.redo,
            HistoryEntry {
                recipe: self.recipe.clone(),
                label: previous.label,
            },
        );
        self.recipe = previous.recipe;
        self.advance_revision();
        true
    }

    pub fn redo(&mut self) -> bool {
        self.finish_gesture();
        let Some(next) = self.redo.pop_back() else {
            return false;
        };
        push_bounded(
            &mut self.undo,
            HistoryEntry {
                recipe: self.recipe.clone(),
                label: next.label,
            },
        );
        self.recipe = next.recipe;
        self.advance_revision();
        true
    }

    fn advance_revision(&mut self) {
        self.revision = self.revision.saturating_add(1);
    }
}

fn push_bounded(stack: &mut VecDeque<HistoryEntry>, entry: HistoryEntry) {
    if stack.len() == HISTORY_LIMIT {
        stack.pop_front();
    }
    stack.push_back(entry);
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
    fn discrete_edits_reset_and_undo_redo_advance_revision() {
        let mut edits = EditSession::default();
        assert!(!edits.is_dirty());
        assert!(edits.set_discrete(exposed(1.0)));
        assert!(edits.is_dirty());
        assert_eq!(edits.revision(), 1);
        assert!(edits.reset_to(EditRecipe::default()));
        assert!(!edits.is_dirty());
        assert_eq!(edits.revision(), 2);
        assert!(edits.undo());
        assert!(edits.is_dirty());
        assert_eq!(edits.recipe().light.exposure_ev, 1.0);
        assert_eq!(edits.revision(), 3);
        assert!(edits.redo());
        assert!(!edits.is_dirty());
        assert_eq!(edits.recipe(), &EditRecipe::default());
        assert_eq!(edits.revision(), 4);
    }

    #[test]
    fn loading_and_saving_a_recipe_establishes_a_clean_baseline() {
        let recipe = exposed(0.75);
        let mut edits = EditSession::from_saved(recipe.clone());
        assert_eq!(edits.recipe(), &recipe);
        assert!(!edits.is_dirty());

        let mut next = recipe;
        next.light.exposure_ev = 1.0;
        assert!(edits.set_discrete(next));
        assert!(edits.is_dirty());
        let revision = edits.revision();
        let saved_recipe = edits.recipe().clone();
        assert!(edits.mark_saved_if_current(revision, &saved_recipe));
        assert!(!edits.is_dirty());
    }

    #[test]
    fn an_older_background_save_cannot_clear_a_newer_revision() {
        let mut edits = EditSession::default();
        let first = exposed(0.5);
        assert!(edits.set_discrete(first.clone()));
        let first_revision = edits.revision();
        let second = exposed(1.0);
        assert!(edits.set_discrete(second.clone()));
        assert!(!edits.mark_saved_if_current(first_revision, &first));
        assert!(edits.is_dirty());
        let second_revision = edits.revision();
        assert!(edits.mark_saved_if_current(second_revision, &second));
        assert!(!edits.is_dirty());
    }

    #[test]
    fn metadata_can_replace_an_untouched_clean_baseline() {
        let mut edits = EditSession::default();
        let mut initialized = EditRecipe::default();
        initialized.color.white_balance = rohditor_edit::WhiteBalance::TemperatureTint {
            temperature: 5_200.0,
            tint: -0.1,
        };
        assert!(edits.replace_clean_baseline(initialized.clone()));
        assert_eq!(edits.recipe(), &initialized);
        assert!(!edits.is_dirty());
        assert!(!edits.can_undo());
    }

    #[test]
    fn rendering_profile_selection_is_one_undoable_edit_and_reset_uses_standard() {
        let mut edits = EditSession::default();
        let mut neutral = EditRecipe::default();
        neutral.rendering.profile = rohditor_edit::RenderingProfileSelection::NEUTRAL;

        assert!(edits.set_discrete(neutral));
        assert_eq!(
            edits.recipe().rendering.profile,
            rohditor_edit::RenderingProfileSelection::NEUTRAL
        );
        assert!(edits.reset_to(EditRecipe::default()));
        assert_eq!(
            edits.recipe().rendering.profile,
            rohditor_edit::RenderingProfileSelection::STANDARD
        );
        assert!(edits.undo());
        assert_eq!(
            edits.recipe().rendering.profile,
            rohditor_edit::RenderingProfileSelection::NEUTRAL
        );
    }

    #[test]
    fn derived_updates_refresh_the_recipe_without_adding_an_undo_step() {
        let mut edits = EditSession::default();
        let mut matched = EditRecipe::default();
        matched.rendering.profile = rohditor_edit::RenderingProfileSelection::MATCHED;
        assert!(edits.set_discrete(matched));
        let revision = edits.revision();
        assert!(edits.is_dirty(), "the profile choice is a user edit");

        assert!(edits.apply_derived(|recipe| {
            recipe.rendering.camera_tone = Some(rohditor_edit::CameraTone::static_fallback());
        }));
        assert!(edits.revision() > revision);
        assert!(edits.recipe().rendering.camera_tone.is_some());
        // Applying the same derived data again changes nothing.
        let revision = edits.revision();
        assert!(!edits.apply_derived(|recipe| {
            recipe.rendering.camera_tone = Some(rohditor_edit::CameraTone::static_fallback());
        }));
        assert_eq!(edits.revision(), revision);
        // Invalid derived data is refused.
        assert!(!edits.apply_derived(|recipe| {
            recipe.rendering.camera_tone = Some(rohditor_edit::CameraTone { knots: vec![] });
        }));

        // One undo reverts the user's profile choice, not just the fit.
        assert!(edits.undo());
        assert_eq!(
            edits.recipe().rendering.profile,
            rohditor_edit::RenderingProfileSelection::STANDARD
        );
        assert!(!edits.can_undo());
    }

    #[test]
    fn derived_updates_keep_an_untouched_document_clean() {
        let mut matched = EditRecipe::default();
        matched.rendering.profile = rohditor_edit::RenderingProfileSelection::MATCHED;
        let mut edits = EditSession::from_saved(matched);
        assert!(!edits.is_dirty());

        assert!(edits.apply_derived(|recipe| {
            recipe.rendering.camera_tone = Some(rohditor_edit::CameraTone::static_fallback());
        }));
        assert!(!edits.is_dirty());
        assert!(!edits.can_undo());

        // Once the user edits, the next derived change travels with the edit.
        assert!(edits.set_discrete(exposed(0.5)));
        assert!(edits.apply_derived(|recipe| {
            recipe.rendering.camera_tone = Some(rohditor_edit::CameraTone {
                knots: vec![[0.0, 0.0], [0.5, 0.6], [1.0, 1.0]],
            });
        }));
        assert!(edits.is_dirty());
    }

    #[test]
    fn the_recipe_at_open_survives_edits_and_autosaves_but_follows_derived_data() {
        let opened = exposed(0.25);
        let mut edits = EditSession::from_saved(opened.clone());
        assert_eq!(edits.opened_recipe(), &opened);

        // Edits and the autosave that follows them leave it alone.
        assert!(edits.set_discrete(exposed(1.0)));
        let (revision, recipe) = (edits.revision(), edits.recipe().clone());
        assert!(edits.mark_saved_if_current(revision, &recipe));
        assert!(!edits.is_dirty());
        assert_eq!(edits.opened_recipe(), &opened);

        // Derived data that depends on the edits does not belong to the photo as opened,
        // not even while the saved recipe is clean.
        assert!(edits.apply_derived(|recipe| {
            recipe.rendering.camera_tone = Some(rohditor_edit::CameraTone::static_fallback());
        }));
        assert_eq!(edits.opened_recipe(), &opened);

        // Data that does not depend on the edits reaches it too.
        assert!(edits.apply_derived_throughout(|recipe| recipe.noise_reduction.chroma = 0.5));
        assert_eq!(edits.opened_recipe().noise_reduction.chroma, 0.5);
        assert_eq!(edits.opened_recipe().light.exposure_ev, 0.25);

        // Back at the opened recipe, derived data is the photo's again.
        assert!(edits.reset_to(edits.opened_recipe().clone()));
        assert!(edits.apply_derived(|recipe| {
            recipe.rendering.camera_tone = Some(rohditor_edit::CameraTone {
                knots: vec![[0.0, 0.0], [0.5, 0.6], [1.0, 1.0]],
            });
        }));
        assert_eq!(edits.opened_recipe(), edits.recipe());
    }

    #[test]
    fn a_new_clean_baseline_is_the_recipe_at_open() {
        let mut edits = EditSession::from_saved(EditRecipe::default());
        assert!(edits.replace_clean_baseline(exposed(0.5)));
        assert_eq!(edits.opened_recipe(), &exposed(0.5));
        // An edited session keeps both.
        assert!(edits.set_discrete(exposed(1.0)));
        assert!(!edits.replace_clean_baseline(exposed(0.7)));
        assert_eq!(edits.opened_recipe(), &exposed(0.5));
    }

    #[test]
    fn one_slider_gesture_has_many_revisions_but_one_undo_step() {
        let mut edits = EditSession::default();
        edits.begin_gesture();
        assert!(edits.set_during_gesture(exposed(0.25)));
        assert!(edits.set_during_gesture(exposed(0.5)));
        assert!(edits.set_during_gesture(exposed(0.75)));
        edits.finish_gesture();

        assert_eq!(edits.revision(), 3);
        assert_eq!(edits.recipe().light.exposure_ev, 0.75);
        assert!(edits.undo());
        assert_eq!(edits.recipe().light.exposure_ev, 0.0);
        assert!(!edits.undo());
    }

    #[test]
    fn a_new_edit_clears_redo_history() {
        let mut edits = EditSession::default();
        assert!(edits.set_discrete(exposed(1.0)));
        assert!(edits.undo());
        assert!(edits.can_redo());
        assert!(edits.set_discrete(exposed(-1.0)));
        assert!(!edits.can_redo());
    }

    #[test]
    fn invalid_recipes_never_enter_the_edit_session() {
        let mut edits = EditSession::default();
        let mut invalid = EditRecipe::default();
        invalid.light.exposure_ev = f32::NAN;

        assert!(!edits.set_discrete(invalid.clone()));
        assert_eq!(edits.revision(), 0);
        assert_eq!(edits.recipe(), &EditRecipe::default());

        edits.begin_gesture();
        assert!(!edits.set_during_gesture(invalid));
        edits.finish_gesture();
        assert_eq!(edits.revision(), 0);
        assert!(!edits.can_undo());
    }

    #[test]
    fn an_applied_crop_is_one_discrete_undo_step() {
        let mut edits = EditSession::default();
        let mut cropped = EditRecipe::default();
        cropped.geometry.crop = Some(rohditor_edit::NormalizedCropRect {
            left: 0.1,
            top: 0.2,
            right: 0.9,
            bottom: 0.8,
        });
        assert!(edits.set_discrete(cropped));
        assert!(edits.undo());
        assert_eq!(edits.recipe().geometry.crop, None);
        assert!(!edits.undo());
    }

    #[test]
    fn stale_or_foreign_preview_tickets_are_rejected() {
        let ticket = PreviewTicket::edited(7, 3, 11);
        let edited = PreviewLane::Edited;
        assert!(ticket.is_current(7, edited, 3, 11));
        assert!(!ticket.is_current(7, edited, 3, 12));
        assert!(!ticket.is_current(7, edited, 4, 11));
        assert!(!ticket.is_current(8, edited, 3, 11));
        assert!(!ticket.is_current(7, PreviewLane::Comparison, 3, 11));
    }

    #[test]
    fn labelled_edits_preserve_labels_across_undo_and_redo() {
        let mut edits = EditSession::default();
        assert_eq!(edits.undo_label(), None);
        assert_eq!(edits.redo_label(), None);

        assert!(edits.set_discrete(exposed(0.5)));
        assert_eq!(edits.undo_label(), None);

        assert!(edits.set_discrete_labelled(exposed(1.2), "Agent: set exposure"));
        assert_eq!(edits.undo_label(), Some("Agent: set exposure"));
        assert_eq!(edits.redo_label(), None);

        assert!(edits.undo());
        assert_eq!(edits.recipe().light.exposure_ev, 0.5);
        assert_eq!(edits.undo_label(), None);
        assert_eq!(edits.redo_label(), Some("Agent: set exposure"));

        assert!(edits.redo());
        assert_eq!(edits.recipe().light.exposure_ev, 1.2);
        assert_eq!(edits.undo_label(), Some("Agent: set exposure"));
        assert_eq!(edits.redo_label(), None);

        // A new edit clears the redo label as well.
        assert!(edits.undo());
        assert_eq!(edits.redo_label(), Some("Agent: set exposure"));
        assert!(edits.set_discrete(exposed(-0.5)));
        assert_eq!(edits.redo_label(), None);
    }
}
