//! The main area shows either the editor (the open photo, its tabs and the filmstrip) or the
//! gallery of the folder or album shown.

use gpui::{Context, IntoElement, div, prelude::*};

use super::Workspace;
use crate::actions::{ShowEditor, ShowGallery};
use crate::assets::Icon;
use crate::panels::filmstrip::FilmstripPanel;
use crate::panels::gallery::GalleryPanel;
use crate::theme::theme;
use crate::ui::button::command_button;

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(super) enum MainView {
    #[default]
    Editor,
    Gallery,
}

impl Workspace {
    pub(super) fn show_gallery(&mut self, cx: &mut Context<Self>) {
        if self.view == MainView::Gallery {
            return;
        }
        self.end_photo_pair(cx);
        self.view = MainView::Gallery;
        self.gallery.update(cx, GalleryPanel::opened);
        cx.notify();
    }

    /// Show the editor with the photo at the gallery's cursor, opening it if it is another one.
    pub(super) fn show_editor(&mut self, cx: &mut Context<Self>) {
        if self.view == MainView::Editor {
            return;
        }
        let cursor = self.library.read(cx).cursor_photo();
        let open = self.session.read(cx).document().map(|d| d.path.clone());
        if let Some(photo) = cursor.filter(|photo| Some(photo) != open.as_ref()) {
            self.session
                .update(cx, |session, cx| session.open_file(photo, cx));
        }
        self.enter_editor(cx);
    }

    /// Show the editor with the photo that is open.
    pub(super) fn enter_editor(&mut self, cx: &mut Context<Self>) {
        if self.view == MainView::Editor {
            return;
        }
        self.view = MainView::Editor;
        if self.filmstrip_open {
            self.filmstrip.update(cx, FilmstripPanel::opened);
        } else {
            // Nothing shows thumbnails any more.
            self.library
                .update(cx, |library, cx| library.set_visible(None, cx));
        }
        cx.notify();
    }

    /// The buttons that switch between the gallery and the editor; the one shown is marked.
    pub(super) fn view_switch(&self) -> impl IntoElement + use<> {
        let theme = theme();
        let gallery = self.view == MainView::Gallery;
        div()
            .flex()
            .items_center()
            .gap_1()
            .child(
                command_button("show-gallery", Icon::Gallery, ShowGallery, true)
                    .when(gallery, |button| button.bg(theme.selected)),
            )
            .child(
                command_button("show-editor", Icon::Image, ShowEditor, true)
                    .when(!gallery, |button| button.bg(theme.selected)),
            )
    }
}
