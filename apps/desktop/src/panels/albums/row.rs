//! One line of the album tree: an album, or one of its photos.

use gpui::{
    AnyElement, ClickEvent, Context, MouseButton, MouseDownEvent, Pixels, Point, Role,
    SharedString, Stateful, Window, div, prelude::*,
};
use rohditor_engine::albums::AlbumTreeRow;
use rohditor_sidecar::PhotoId;

use super::AlbumsPanel;
use crate::assets::Icon;
use crate::panels::photo_menu::{
    add_to_album, apply_preset, export_selection, merge_photos, paste_settings, path_entries,
    sync_settings,
};
use crate::theme::{RADIUS, SMALL_FONT_SIZE, theme};
use crate::ui::button::icon;
use crate::ui::menu::MenuEntry;
use crate::ui::test_id::TestId as _;
use crate::ui::tree;

impl AlbumsPanel {
    pub(super) fn row(
        &self,
        index: usize,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let library = self.commands.library.read(cx);
        let album_tree = library.album_tree();
        let row = album_tree.rows().get(index)?.clone();
        let at_cursor = self.focus.is_focused(window) && album_tree.cursor_row() == Some(index);
        let element = match row {
            AlbumTreeRow::Album {
                name,
                photos,
                expanded,
            } => self.album_row(index, name, photos, expanded, cx),
            AlbumTreeRow::Photo {
                album, id, name, ..
            } => self.photo_row(index, album, id, name, cx),
        };
        let theme = theme();
        let element = element.border_color(if at_cursor {
            theme.accent
        } else {
            gpui::transparent_black()
        });
        Some(div().w_full().px_1().child(element).into_any_element())
    }

    fn album_row(
        &self,
        index: usize,
        name: String,
        photos: usize,
        expanded: bool,
        cx: &mut Context<Self>,
    ) -> Stateful<gpui::Div> {
        let theme = theme();
        let shown = self.commands.library.read(cx).shown_album() == Some(name.as_str());
        let label = SharedString::from(name.clone());
        let (clicked, opened, toggled) = (name.clone(), name.clone(), name);
        let chevron = tree::chevron(Some(expanded), theme.faint)
            .test_id(format!("album-chevron:{label}"))
            .on_click(cx.listener(move |this, _, _, cx| {
                cx.stop_propagation();
                this.commands.library.update(cx, |library, cx| {
                    library.change_album_tree(|tree, albums| tree.toggle(&toggled, albums), cx);
                });
            }));
        line(index, label.clone(), 0)
            .aria_selected(shown)
            .aria_expanded(expanded)
            .text_color(if shown { theme.text } else { theme.muted })
            .hover(move |style| style.bg(theme.hover))
            .child(chevron)
            .child(icon(
                Icon::Album,
                if shown { theme.accent } else { theme.muted },
            ))
            .child(div().flex_1().min_w_0().truncate().child(label.clone()))
            .children(self.publish_mark(&label, cx))
            .child(
                div()
                    .flex_none()
                    .text_size(SMALL_FONT_SIZE)
                    .text_color(theme.faint)
                    .child(photos.to_string()),
            )
            .test_id(format!("album:{label}"))
            .on_click(cx.listener(move |this, _, _, cx| this.click_album(&clicked, cx)))
            .on_mouse_down(
                MouseButton::Right,
                cx.listener(move |this, event: &MouseDownEvent, window, cx| {
                    this.show_album_menu(&opened, event.position, window, cx);
                }),
            )
    }

    fn photo_row(
        &self,
        index: usize,
        album: String,
        id: PhotoId,
        name: String,
        cx: &mut Context<Self>,
    ) -> Stateful<gpui::Div> {
        let theme = theme();
        let selected = self.commands.library.read(cx).is_selected_id(&id);
        let open = self.open.as_ref() == Some(&id);
        let label = SharedString::from(name);
        let (menu_album, menu_id) = (album.clone(), id.clone());
        let element = line(index, label.clone(), 1)
            .aria_selected(selected)
            .text_color(if open || selected {
                theme.text
            } else {
                theme.muted
            })
            .child(tree::chevron(None, theme.faint))
            .child(icon(
                Icon::Image,
                if open { theme.accent } else { theme.faint },
            ))
            .child(div().min_w_0().truncate().child(label.clone()))
            .test_id(format!("album:{album}/{label}"))
            .on_click(cx.listener(move |this, event: &ClickEvent, _, cx| {
                this.click_photo(&album, id.clone(), event.modifiers(), cx);
            }))
            .on_mouse_down(
                MouseButton::Right,
                cx.listener(move |this, event: &MouseDownEvent, window, cx| {
                    this.show_photo_menu(&menu_album, &menu_id, event.position, window, cx);
                }),
            );
        if selected {
            element.bg(theme.selected)
        } else {
            element.hover(move |style| style.bg(theme.hover))
        }
    }

    /// The menu of a photo, which is about the selection like everywhere else.
    fn show_photo_menu(
        &self,
        album: &str,
        photo: &PhotoId,
        at: Point<Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.commands
            .library
            .update(cx, |library, cx| library.select_for_menu(photo, cx));
        let (commands, album) = (self.commands.clone(), album.to_owned());
        let remove = MenuEntry::new("Remove from Album", move |_, cx| {
            commands.remove_selected_from(&album, cx);
        });
        let mut entries = vec![
            add_to_album(),
            export_selection(),
            paste_settings(),
            sync_settings(),
            apply_preset(),
            remove,
        ];
        if self.commands.library.read(cx).selected_count() >= 2 {
            entries.push(merge_photos());
        }
        entries.extend(path_entries(photo.path()));
        self.commands.overlays.update(cx, |overlays, cx| {
            overlays.show_menu(at, entries, window, cx);
        });
    }
}

/// What album and photo rows share.
fn line(index: usize, label: SharedString, depth: usize) -> Stateful<gpui::Div> {
    div()
        .id(index)
        .role(Role::TreeItem)
        .aria_label(label)
        .relative()
        .flex()
        .items_center()
        .gap_1()
        .h(tree::ROW_HEIGHT)
        .w_full()
        .pl(tree::indent(depth))
        .pr_2()
        .rounded(RADIUS)
        .border_1()
        .cursor_pointer()
}
