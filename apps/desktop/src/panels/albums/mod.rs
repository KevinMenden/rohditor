//! Left dock: the albums, with their photos listed below them while expanded.

mod commands;
mod row;

use std::path::PathBuf;

use gpui::{
    Action, App, Context, Entity, FocusHandle, IntoElement, KeyBinding, Modifiers, MouseButton,
    Pixels, Point, Render, Role, ScrollStrategy, UniformListScrollHandle, Window, actions, div,
    prelude::*, uniform_list,
};
use rohditor_engine::albums::AlbumTreeRow;
use rohditor_engine::catalog::folder_tree::TreeNavigation;

pub use commands::AlbumCommands;

use crate::actions::{ExportPhotos, NewAlbum};
use crate::session::Session;
use crate::theme::{SMALL_FONT_SIZE, theme};
use crate::ui::button::button;
use crate::ui::keys::{Confirm, SelectNext, SelectPrevious};
use crate::ui::menu::MenuEntry;
use crate::ui::tree::{self, Enter, First, Last, Leave};

const CONTEXT: &str = "Albums";

actions!(albums, [RenameAlbum, DeleteAlbum]);

pub fn bind_keys(cx: &mut App) {
    tree::bind_keys(CONTEXT, cx);
    let context = Some(CONTEXT);
    cx.bind_keys([
        KeyBinding::new("f2", RenameAlbum, context),
        KeyBinding::new("delete", DeleteAlbum, context),
    ]);
}

pub struct AlbumsPanel {
    commands: AlbumCommands,
    session: Entity<Session>,
    /// The open photo, which stands out.
    open: Option<PathBuf>,
    focus: FocusHandle,
    scroll: UniformListScrollHandle,
}

impl AlbumsPanel {
    pub fn new(commands: AlbumCommands, session: Entity<Session>, cx: &mut Context<Self>) -> Self {
        cx.observe(&commands.library, |_, _, cx| cx.notify())
            .detach();
        cx.observe(&session, |panel, session, cx| {
            let open = session.read(cx).document().map(|document| &document.path);
            if panel.open.as_ref() != open {
                panel.open = open.cloned();
                cx.notify();
            }
        })
        .detach();
        Self {
            commands,
            session,
            open: None,
            focus: cx.focus_handle().tab_stop(true),
            scroll: UniformListScrollHandle::new(),
        }
    }

    fn click_album(&self, album: &str, cx: &mut Context<Self>) {
        self.commands
            .library
            .update(cx, |library, cx| library.click_album(album, cx));
    }

    /// Show the photo's album, select the photo and, on a plain click, open it.
    fn click_photo(
        &self,
        album: &str,
        photo: PathBuf,
        modifiers: Modifiers,
        cx: &mut Context<Self>,
    ) {
        let open = self.commands.library.update(cx, |library, cx| {
            library.click_album_photo(album, &photo, modifiers, cx)
        });
        if open {
            self.session
                .update(cx, |session, cx| session.open_file(photo, cx));
        }
    }

    fn navigate(&mut self, step: TreeNavigation, cx: &mut Context<Self>) {
        let row = self.commands.library.update(cx, |library, cx| {
            library.change_album_tree(|tree, albums| tree.navigate(step, albums), cx)
        });
        if let Some(row) = row {
            self.scroll.scroll_to_item(row, ScrollStrategy::Nearest);
        }
    }

    /// The row the keys are about.
    fn current(&self, cx: &App) -> Option<AlbumTreeRow> {
        let tree = self.commands.library.read(cx).album_tree();
        tree.cursor_row().map(|row| tree.rows()[row].clone())
    }

    /// The album at the cursor. Its photos do not count: F2 and Delete are
    /// about albums.
    fn current_album(&self, cx: &App) -> Option<String> {
        match self.current(cx)? {
            AlbumTreeRow::Album { name, .. } => Some(name),
            AlbumTreeRow::Photo { .. } => None,
        }
    }

    /// What a click on the cursor's row does.
    fn confirm(&mut self, cx: &mut Context<Self>) {
        match self.current(cx) {
            Some(AlbumTreeRow::Album { name, .. }) => self.click_album(&name, cx),
            Some(AlbumTreeRow::Photo { album, path, .. }) => {
                self.click_photo(&album, path, Modifiers::default(), cx);
            }
            None => {}
        }
    }

    fn show_album_menu(
        &self,
        album: &str,
        at: Point<Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let entry = |label, run: fn(&AlbumCommands, String, &mut Window, &mut App)| {
            let (commands, album) = (self.commands.clone(), album.to_owned());
            MenuEntry::new(label, move |window, cx| {
                run(&commands, album.clone(), window, cx);
            })
        };
        let photos = self
            .commands
            .library
            .read(cx)
            .albums()
            .iter()
            .find(|candidate| candidate.name() == album)
            .map(|album| album.photos().to_vec())
            .unwrap_or_default();
        let export = MenuEntry::new("Export Photos…", move |window, cx| {
            window.dispatch_action(ExportPhotos(photos.clone()).boxed_clone(), cx);
        });
        let entries = vec![
            export,
            entry("Rename…", AlbumCommands::rename).key(Some("F2".into())),
            entry("Delete…", AlbumCommands::delete).key(Some("Delete".into())),
        ];
        self.commands.overlays.update(cx, |overlays, cx| {
            overlays.show_menu(at, entries, window, cx);
        });
    }

    /// Instead of the tree while there are no albums.
    fn empty(&self) -> impl IntoElement + use<> {
        div()
            .flex()
            .flex_col()
            .items_start()
            .gap_2()
            .p_3()
            .text_color(theme().faint)
            .child("No albums yet.")
            .child(button("new-album", "New Album…", |_, window, cx| {
                window.dispatch_action(Box::new(NewAlbum), cx);
            }))
    }

    fn tree(&self, count: usize, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let list = uniform_list(
            "albums",
            count,
            cx.processor(
                |this: &mut Self, range: std::ops::Range<usize>, window, cx| {
                    range
                        .filter_map(|index| this.row(index, window, cx))
                        .collect::<Vec<_>>()
                },
            ),
        )
        .track_scroll(&self.scroll)
        .size_full()
        .py_1();
        div()
            .id("album-tree")
            .role(Role::Tree)
            .aria_label("Albums")
            .key_context(CONTEXT)
            .track_focus(&self.focus)
            // A click leaves the arrow keys to the photo.
            .on_mouse_down(MouseButton::Left, |_, window, _| window.prevent_default())
            .on_action(cx.listener(|this, _: &SelectNext, _, cx| {
                this.navigate(TreeNavigation::Down, cx);
            }))
            .on_action(cx.listener(|this, _: &SelectPrevious, _, cx| {
                this.navigate(TreeNavigation::Up, cx);
            }))
            .on_action(cx.listener(|this, _: &Leave, _, cx| {
                this.navigate(TreeNavigation::Left, cx);
            }))
            .on_action(cx.listener(|this, _: &Enter, _, cx| {
                this.navigate(TreeNavigation::Right, cx);
            }))
            .on_action(cx.listener(|this, _: &First, _, cx| {
                this.navigate(TreeNavigation::Home, cx);
            }))
            .on_action(cx.listener(|this, _: &Last, _, cx| {
                this.navigate(TreeNavigation::End, cx);
            }))
            .on_action(cx.listener(|this, _: &Confirm, _, cx| this.confirm(cx)))
            .on_action(cx.listener(|this, _: &RenameAlbum, window, cx| {
                if let Some(album) = this.current_album(cx) {
                    this.commands.rename(album, window, cx);
                }
            }))
            .on_action(cx.listener(|this, _: &DeleteAlbum, window, cx| {
                if let Some(album) = this.current_album(cx) {
                    this.commands.delete(album, window, cx);
                }
            }))
            .flex_1()
            .min_h_0()
            .child(list)
    }
}

impl Render for AlbumsPanel {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = theme();
        let library = self.commands.library.read(cx);
        let count = library.album_tree().rows().len();
        let warnings = library.album_warnings().to_vec();
        div()
            .flex()
            .flex_col()
            .size_full()
            .child(if count == 0 {
                self.empty().into_any_element()
            } else {
                self.tree(count, cx).into_any_element()
            })
            .children(warnings.into_iter().map(|text| {
                div()
                    .flex_none()
                    .p_2()
                    .border_t_1()
                    .border_color(theme.border)
                    .text_size(SMALL_FONT_SIZE)
                    .text_color(theme.warning)
                    .child(text)
            }))
    }
}
