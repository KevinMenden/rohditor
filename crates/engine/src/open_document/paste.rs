//! Pasting copied settings onto the open photo.

use rohditor_edit::RecipeSection;

use super::OpenDocument;
use crate::copy_paste::CopiedSettings;
use crate::presets::ApplyOptions;

impl OpenDocument {
    /// Paste `sections` of `copied` (`None` for all of them) as one undo step.
    /// Returns whether the recipe changed, and says so if not.
    pub fn paste_settings(
        &mut self,
        copied: &CopiedSettings,
        sections: Option<&[RecipeSection]>,
    ) -> bool {
        let options = ApplyOptions {
            sections: sections.map(<[_]>::to_vec),
            ..ApplyOptions::default()
        };
        let base = self.edits.recipe().clone();
        let (next, lens_left_out) =
            self.apply_leaving_out_missing_lens(&base, options, |options| {
                copied.apply(&base, options)
            });
        if !self.edits.set_discrete(next) {
            self.notice = Some("The pasted settings change nothing here".to_owned());
            return false;
        }
        if lens_left_out {
            self.notice = Some(
                self.lens_profiles
                    .problem()
                    .unwrap_or_else(|| "The photo does not have the lens profile".to_owned()),
            );
        }
        true
    }
}

#[cfg(test)]
// Tests unwrap freely; a failure panics with a useful backtrace anyway.
#[allow(clippy::unwrap_used)]
mod tests {
    use std::path::{Path, PathBuf};

    use rohditor_core::default_recipe;
    use rohditor_edit::{EditRecipe, LensProfileSelection, RecipeSection as Section};

    use super::*;

    fn document() -> OpenDocument {
        OpenDocument::opening(1, PathBuf::from("fixture.arw"), default_recipe(None), None)
    }

    fn copied(sections: &[Section]) -> CopiedSettings {
        let mut recipe = EditRecipe::default();
        recipe.light.exposure_ev = 1.0;
        recipe.presence.clarity = 0.4;
        recipe.optics.profile = LensProfileSelection::Automatic;
        CopiedSettings::new(Path::new("source.arw"), &recipe, sections).unwrap()
    }

    #[test]
    fn a_paste_is_one_undo_step_and_leaves_other_sections() {
        let mut document = document();
        let mut own = document.edits.recipe().clone();
        own.color.saturation = 0.25;
        assert!(document.edits.set_discrete(own));

        assert!(document.paste_settings(&copied(&[Section::Tone, Section::Presence]), None));

        let recipe = document.edits.recipe();
        assert_eq!(recipe.light.exposure_ev, 1.0);
        assert_eq!(recipe.presence.clarity, 0.4);
        assert_eq!(recipe.color.saturation, 0.25);
        assert!(document.edits.undo());
        assert_eq!(document.edits.recipe().light.exposure_ev, 0.0);
        assert_eq!(document.edits.recipe().color.saturation, 0.25);
    }

    #[test]
    fn only_the_chosen_sections_are_pasted() {
        let mut document = document();
        let copied = copied(&[Section::Tone, Section::Presence]);

        assert!(document.paste_settings(&copied, Some(&[Section::Presence])));

        assert_eq!(document.edits.recipe().presence.clarity, 0.4);
        assert_eq!(document.edits.recipe().light.exposure_ev, 0.0);
    }

    #[test]
    fn a_paste_without_an_effect_says_so() {
        let mut document = document();
        let copied = copied(&[Section::Tone]);
        assert!(document.paste_settings(&copied, None));
        document.notice = None;
        assert!(!document.paste_settings(&copied, None));
        assert!(document.notice.is_some());
    }

    #[test]
    fn a_lens_profile_that_the_photo_lacks_is_left_out() {
        let mut document = document();

        assert!(document.paste_settings(&copied(&[Section::Tone, Section::Optics]), None));

        assert_eq!(document.edits.recipe().light.exposure_ev, 1.0);
        assert_eq!(
            document.edits.recipe().optics.profile,
            LensProfileSelection::Off
        );
        assert!(document.notice.is_some(), "it says so");
    }
}
