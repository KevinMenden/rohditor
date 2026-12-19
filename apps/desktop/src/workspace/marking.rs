//! Rating, labelling and flagging the selected photos, auto-advance while culling, and the
//! filter by those marks.

use gpui::{Context, Div, Stateful, prelude::*};
use rohditor_catalog::marks::MarksFilter;

use super::Workspace;
use super::views::MainView;
use crate::actions::{
    FilterByFlag, FilterByLabel, FilterByRating, FlagPhotos, LabelPhotos, RatePhotos,
};
use crate::library::Library;
use crate::panels::gallery::GalleryPanel;

impl Workspace {
    pub(super) fn with_marking_actions(
        &self,
        root: Stateful<Div>,
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        root.on_action(cx.listener(|this, action: &RatePhotos, _, cx| {
            let rating = action.0;
            this.mark(
                |library, write_xmp, cx| library.rate_selection(rating, write_xmp, cx),
                cx,
            );
        }))
        .on_action(cx.listener(|this, action: &LabelPhotos, _, cx| {
            let label = action.0;
            this.mark(
                |library, write_xmp, cx| library.label_selection(label, write_xmp, cx),
                cx,
            );
        }))
        .on_action(cx.listener(|this, action: &FlagPhotos, _, cx| {
            let flag = action.0;
            this.mark(
                |library, write_xmp, cx| library.flag_selection(flag, write_xmp, cx),
                cx,
            );
        }))
        .on_action(cx.listener(|this, action: &FilterByRating, _, cx| {
            let min_rating = action.0;
            this.filter(
                |filter| MarksFilter {
                    min_rating,
                    ..filter
                },
                cx,
            );
        }))
        .on_action(cx.listener(|this, action: &FilterByLabel, _, cx| {
            let label = action.0;
            this.filter(|filter| MarksFilter { label, ..filter }, cx);
        }))
        .on_action(cx.listener(|this, action: &FilterByFlag, _, cx| {
            let flag = action.0;
            this.filter(|filter| MarksFilter { flag, ..filter }, cx);
        }))
    }

    /// Mark the selected photos. With auto-advance on, a mark given to one photo alone then
    /// moves on to the next photo shown, so a shoot is culled with one key per photo: the
    /// editor opens it, the gallery puts its cursor on it.
    fn mark(
        &mut self,
        mark: impl FnOnce(&mut Library, bool, &mut Context<Library>) -> Result<(), String>,
        cx: &mut Context<Self>,
    ) {
        let settings = self.session.read(cx).settings();
        let (advance, write_xmp) = (settings.auto_advance(), settings.write_xmp_sidecars());
        // Before marking: the mark may make the filter hide the marked photo.
        let next = advance
            .then(|| match self.view {
                MainView::Editor => self.library.read(cx).after_marking(),
                MainView::Gallery => self.library.read(cx).after_marking_cursor(),
            })
            .flatten();
        let result = self
            .library
            .update(cx, |library, cx| mark(library, write_xmp, cx));
        if result.is_ok()
            && let Some(next) = next
        {
            match self.view {
                MainView::Editor => self
                    .session
                    .update(cx, |session, cx| session.open_file(next, cx)),
                MainView::Gallery => {
                    self.library
                        .update(cx, |library, cx| library.select_only(&next, cx));
                    self.gallery.update(cx, GalleryPanel::cursor_moved);
                }
            }
        }
        self.toast_failure(result, cx);
    }

    fn filter(&mut self, change: impl FnOnce(MarksFilter) -> MarksFilter, cx: &mut Context<Self>) {
        self.library.update(cx, |library, cx| {
            let filter = change(library.filter());
            library.set_filter(filter, cx);
        });
    }
}
