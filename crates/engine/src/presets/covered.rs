//! What a preset sets: whole **Sections**, and single values of others.

#[cfg(test)]
mod tests;

use rohditor_edit::{EditRecipe, Parameter, RecipeSection, copy_parameters, copy_sections};

use super::ApplyOptions;

/// The part of a recipe that a preset sets. Everything else stays as it is in the photo.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Covered {
    /// Sections it replaces as a whole.
    pub sections: Vec<RecipeSection>,
    /// Single values it sets in other sections.
    pub parameters: Vec<Parameter>,
    /// Whether it turns black and white mode on or off, which is no [`Parameter`]. The mixer can
    /// then stay the photo's.
    pub black_and_white_mode: bool,
}

impl Covered {
    /// The same in the Edit panel's order, without duplicates and without values of sections
    /// that are covered as a whole.
    pub(super) fn normalized(&self) -> Self {
        let whole = |section| self.sections.contains(&section);
        Self {
            sections: (RecipeSection::ALL.into_iter())
                .filter(|section| whole(*section))
                .collect(),
            parameters: Parameter::all()
                .filter(|parameter| self.parameters.contains(parameter))
                .filter(|parameter| !whole(parameter.section()))
                .collect(),
            black_and_white_mode: self.black_and_white_mode && !whole(RecipeSection::BlackAndWhite),
        }
    }

    /// The sections of which at least one value is covered, in the Edit panel's order.
    pub(super) fn touched_sections(&self) -> Vec<RecipeSection> {
        (RecipeSection::ALL.into_iter())
            .filter(|section| {
                self.sections.contains(section)
                    || (self.parameters.iter()).any(|parameter| parameter.section() == *section)
                    || self.black_and_white_mode && *section == RecipeSection::BlackAndWhite
            })
            .collect()
    }

    /// The part that `options` lets through.
    pub(super) fn restricted(&self, options: &ApplyOptions) -> Self {
        let requested = options.sections.as_deref();
        let applied = |section: RecipeSection| {
            requested.is_none_or(|requested| requested.contains(&section))
                && !options.unavailable.contains(&section)
        };
        let mut restricted = self.clone();
        restricted.sections.retain(|section| applied(*section));
        (restricted.parameters).retain(|parameter| applied(parameter.section()));
        restricted.black_and_white_mode &= applied(RecipeSection::BlackAndWhite);
        restricted
    }

    /// `base` with the covered values taken from `source`.
    pub(super) fn copy(&self, base: &EditRecipe, source: &EditRecipe) -> EditRecipe {
        let next = copy_sections(base, source, &self.sections);
        let mut next = copy_parameters(&next, source, source, &self.parameters);
        if self.black_and_white_mode {
            next.color.black_and_white.enabled = source.color.black_and_white.enabled;
        }
        next
    }
}
