//! Rating, labelling and flagging the selected photos, and showing only some of them.

use std::path::{Path, PathBuf};

use gpui::Context;
use rohditor_catalog::marks::{ColorLabel, MarksChange, MarksFilter, PhotoMarks, PickFlag};
use rohditor_engine::catalog::CatalogState;
use rohditor_engine::catalog::marking::{mark_photos, toggle_label};

use super::Library;

impl Library {
    /// Which photos are shown, by rating, color label and pick flag.
    pub fn filter(&self) -> MarksFilter {
        self.state.filter
    }

    pub fn set_filter(&mut self, filter: MarksFilter, cx: &mut Context<Self>) {
        self.state.filter = filter;
        self.tick(cx);
    }

    /// Give the selected photos this many stars; 0 takes them away. With `write_xmp`, the new
    /// marks also go to the photos' XMP sidecars (so for the other marking methods).
    pub fn rate_selection(
        &mut self,
        rating: u8,
        write_xmp: bool,
        cx: &mut Context<Self>,
    ) -> Result<(), String> {
        self.mark_selection(|_, _| MarksChange::Rating(rating), write_xmp, cx)
    }

    /// Give `photo` this many stars, and with it the other selected photos if it is one of them.
    /// The selection stays as it is.
    pub fn rate_photo(
        &mut self,
        photo: &Path,
        rating: u8,
        write_xmp: bool,
        cx: &mut Context<Self>,
    ) -> Result<(), String> {
        if self.state.selection.contains(photo) {
            return self.rate_selection(rating, write_xmp, cx);
        }
        let change = MarksChange::Rating(rating);
        self.mark(&[photo.to_path_buf()], change, write_xmp, cx)
    }

    /// The marks of `photo`, or `None` when the folder or album shown does not have it.
    pub fn marks_of(&self, photo: &Path) -> Option<PhotoMarks> {
        let index = self.catalog.entry_index_for_path(photo)?;
        self.catalog.marks(index)
    }

    /// Give the selected photos `label`, or take it away when they all have it. `None` takes any
    /// label away.
    pub fn label_selection(
        &mut self,
        label: Option<ColorLabel>,
        write_xmp: bool,
        cx: &mut Context<Self>,
    ) -> Result<(), String> {
        self.mark_selection(
            |catalog, photos| match label {
                Some(label) => toggle_label(catalog, photos, label),
                None => MarksChange::Label(None),
            },
            write_xmp,
            cx,
        )
    }

    /// Give the selected photos `flag`; [`PickFlag::Unflagged`] takes it away.
    pub fn flag_selection(
        &mut self,
        flag: PickFlag,
        write_xmp: bool,
        cx: &mut Context<Self>,
    ) -> Result<(), String> {
        self.mark_selection(|_, _| MarksChange::Flag(flag), write_xmp, cx)
    }

    /// The photo to open after the open one was marked on its own, for auto-advance. Asked
    /// before marking, since the mark may make the filter hide the open photo.
    pub fn after_marking(&self) -> Option<PathBuf> {
        let next = self.state.after_marking(&self.catalog);
        next.map(Path::to_path_buf)
    }

    /// The photo to put the gallery's cursor on after the cursor's photo was marked on its own,
    /// for auto-advance. Asked before marking, like [`Self::after_marking`].
    pub fn after_marking_cursor(&self) -> Option<PathBuf> {
        let next = self.state.after_marking_cursor(&self.catalog);
        next.map(Path::to_path_buf)
    }

    /// [`Self::mark`] the selected photos, if there are any.
    fn mark_selection(
        &mut self,
        change: impl FnOnce(&CatalogState, &[PathBuf]) -> MarksChange,
        write_xmp: bool,
        cx: &mut Context<Self>,
    ) -> Result<(), String> {
        let photos = self.selected_photos();
        if photos.is_empty() {
            return Ok(());
        }
        let change = change(&self.catalog, &photos);
        self.mark(&photos, change, write_xmp, cx)
    }

    /// Write a change to the sidecars of `photos`. Says how many could not be changed, and why
    /// the first could not.
    fn mark(
        &mut self,
        photos: &[PathBuf],
        change: MarksChange,
        write_xmp: bool,
        cx: &mut Context<Self>,
    ) -> Result<(), String> {
        let errors = mark_photos(&mut self.catalog, photos, change, write_xmp);
        for photo in photos {
            self.notify_sidecar_saved(photo.clone());
        }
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
