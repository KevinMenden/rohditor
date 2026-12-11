//! Rating and labelling the selected photos, and showing only some of them.

use std::path::PathBuf;

use gpui::Context;
use rohditor_engine::catalog::CatalogState;
use rohditor_engine::catalog::marking::{mark_photos, toggle_label};
use rohditor_engine::marks::{ColorLabel, MarksChange, MarksFilter};

use super::Library;

impl Library {
    /// Which photos are shown, by rating and color label.
    pub fn filter(&self) -> MarksFilter {
        self.state.filter
    }

    pub fn set_filter(&mut self, filter: MarksFilter, cx: &mut Context<Self>) {
        self.state.filter = filter;
        self.tick(cx);
    }

    /// Give the selected photos this many stars; 0 takes them away.
    pub fn rate_selection(&mut self, rating: u8, cx: &mut Context<Self>) -> Result<(), String> {
        self.mark_selection(|_, _| MarksChange::Rating(rating), cx)
    }

    /// Give the selected photos `label`, or take it away when they all have it. `None` takes any
    /// label away.
    pub fn label_selection(
        &mut self,
        label: Option<ColorLabel>,
        cx: &mut Context<Self>,
    ) -> Result<(), String> {
        self.mark_selection(
            |catalog, photos| match label {
                Some(label) => toggle_label(catalog, photos, label),
                None => MarksChange::Label(None),
            },
            cx,
        )
    }

    /// Write a change to the selected photos' sidecars. Says how many could not be changed, and
    /// why the first could not.
    fn mark_selection(
        &mut self,
        change: impl FnOnce(&CatalogState, &[PathBuf]) -> MarksChange,
        cx: &mut Context<Self>,
    ) -> Result<(), String> {
        let photos = self.selected_photos();
        if photos.is_empty() {
            return Ok(());
        }
        let change = change(&self.catalog, &photos);
        let errors = mark_photos(&mut self.catalog, &photos, change);
        // The filter may hide what was just marked.
        self.tick(cx);
        let Some(first) = errors.first() else {
            return Ok(());
        };
        let count = errors.len();
        let photos = if count == 1 { "photo" } else { "photos" };
        Err(format!("{count} {photos} could not be marked: {first}"))
    }
}
