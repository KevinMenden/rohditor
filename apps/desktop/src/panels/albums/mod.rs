//! Left dock: the albums, with their photos listed below them while expanded.

mod commands;
mod publish;
mod row;

use gpui::{
    Action, App, Context, FocusHandle, IntoElement, KeyBinding, Modifiers, MouseButton, Pixels,
    Point, Render, Role, ScrollStrategy, UniformListScrollHandle, Window, actions, div, prelude::*,
    uniform_list,
};
use rohditor_engine::albums::AlbumTreeRow;
use rohditor_engine::catalog::folder_tree::TreeNavigation;
use rohditor_sidecar::PhotoId;

pub use commands::AlbumCommands;
pub use publish::EXPORT_RUNNING;
use publish::PublishCounts;

use crate::actions::{ExportPhotos, NewAlbum};
use crate::theme::{SMALL_FONT_SIZE, theme};
use crate::ui::button::button;
use crate::ui::keys::{Confirm, SelectNext, SelectPrevious};
use crate::ui::menu::MenuEntry;
use crate::ui::test_id::TestId as _;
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
    /// What is known about the linked albums.
    publish: PublishCounts,
    /// The open photo, which stands out.
    open: Option<PhotoId>,
    focus: FocusHandle,
    scroll: UniformListScrollHandle,
}

impl AlbumsPanel {
    pub fn new(commands: AlbumCommands, cx: &mut Context<Self>) -> Self {
        cx.observe(&commands.library, |panel, _, cx| {
            panel.count_shown_album(cx);
            cx.notify();
        })
        .detach();
        cx.subscribe(&commands.session, |panel, _, ended, cx| {
            panel.publish_ended(ended, cx);
        })
        .detach();
        cx.observe(&commands.session, |panel, session, cx| {
            let open = session
                .read(cx)
                .document()
                .map(|document| document.photo_id());
            if panel.open != open {
                panel.open = open;
                cx.notify();
            }
        })
        .detach();
        Self {
            commands,
            publish: PublishCounts::default(),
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
        photo: PhotoId,
        modifiers: Modifiers,
        cx: &mut Context<Self>,
    ) {
        let open = self.commands.library.update(cx, |library, cx| {
            library.click_album_photo(album, &photo, modifiers, cx)
        });
        if open {
            self.commands
                .session
                .update(cx, |session, cx| session.open_photo(photo, cx));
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
            Some(AlbumTreeRow::Photo { album, id, .. }) => {
                self.click_photo(&album, id, Modifiers::default(), cx);
            }
            None => {}
        }
    }

    fn show_album_menu(
        &mut self,
        album: &str,
        at: Point<Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.count_unpublished(album, cx);
        let entry = |label, run: fn(&AlbumCommands, String, &mut Window, &mut App)| {
            let (commands, album) = (self.commands.clone(), album.to_owned());
            MenuEntry::new(label, move |window, cx| {
                run(&commands, album.clone(), window, cx);
            })
        };
        let found = self.commands.library.read(cx).album(album);
        let photos = found
            .map(|album| album.photos().to_vec())
            .unwrap_or_default();
        let linked = found.is_some_and(|album| album.publish_target().is_some());
        let export = MenuEntry::new("Export Photos…", move |window, cx| {
            window.dispatch_action(ExportPhotos(photos.clone()).boxed_clone(), cx);
        });
        let mut entries = vec![export];
        if linked {
            entries.push(entry("Publish", AlbumCommands::publish));
            entries.push(entry("Publish Settings…", AlbumCommands::publish_settings));
        } else {
            entries.push(entry("Publish…", AlbumCommands::publish));
        }
        entries.extend([
            entry("Rename…", AlbumCommands::rename).key(Some("F2".into())),
            entry("Delete…", AlbumCommands::delete).key(Some("Delete".into())),
        ]);
        self.commands.overlays.update(cx, |overlays, cx| {
            overlays.show_menu(at, entries, window, cx);
        });
    }

    fn show_smart_collection_menu(
        &self,
        name: &str,
        at: Point<Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let entry = |label, run: fn(&AlbumCommands, String, &mut Window, &mut App)| {
            let (commands, name) = (self.commands.clone(), name.to_owned());
            MenuEntry::new(label, move |window, cx| {
                run(&commands, name.clone(), window, cx);
            })
        };
        let mut entries = Vec::new();
        let library = self.commands.library.read(cx);
        if library.shown_smart_collection() == Some(name) {
            let photos: Vec<PhotoId> = (0..library.len())
                .filter_map(|pos| library.photo(pos).map(|p| p.id))
                .collect();
            if !photos.is_empty() {
                entries.push(MenuEntry::new("Export Photos…", move |window, cx| {
                    window.dispatch_action(ExportPhotos(photos.clone()).boxed_clone(), cx);
                }));
            }
        }
        entries.push(entry("Rename…", AlbumCommands::rename_smart_collection));
        entries.push(entry("Delete…", AlbumCommands::delete_smart_collection));
        self.commands.overlays.update(cx, |overlays, cx| {
            overlays.show_menu(at, entries, window, cx);
        });
    }

    fn smart_collections_section(&self, cx: &mut Context<Self>) -> Option<gpui::AnyElement> {
        let theme = theme();
        let library = self.commands.library.read(cx);
        let collections: Vec<(String, String)> = library
            .smart_collections()
            .iter()
            .map(|c| (c.name().to_owned(), c.query().summary()))
            .collect();
        if collections.is_empty() {
            return None;
        }
        let shown = library.shown_smart_collection().map(str::to_owned);
        let rows: Vec<_> = collections
            .into_iter()
            .enumerate()
            .map(|(index, (name, summary))| {
                let active = shown.as_deref() == Some(name.as_str());
                let click_name = name.clone();
                let menu_name = name.clone();
                div()
                    .id(("smart-collection-row", index))
                    .test_id(format!("smart-collection:{name}"))
                    .flex()
                    .items_center()
                    .gap_1p5()
                    .h(gpui::px(24.0))
                    .px_2()
                    .cursor_pointer()
                    .text_color(if active { theme.text } else { theme.muted })
                    .when(active, |row| row.bg(theme.selected))
                    .when(!active, |row| row.hover(move |s| s.bg(theme.hover)))
                    .on_mouse_down(MouseButton::Left, |_, window, _| window.prevent_default())
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.commands.library.update(cx, |library, cx| {
                            library.show_smart_collection(&click_name, cx);
                        });
                    }))
                    .on_mouse_down(
                        MouseButton::Right,
                        cx.listener(move |this, event: &gpui::MouseDownEvent, window, cx| {
                            this.show_smart_collection_menu(&menu_name, event.position, window, cx);
                        }),
                    )
                    .child(crate::ui::button::icon(
                        crate::assets::Icon::Search,
                        if active { theme.accent } else { theme.faint },
                    ))
                    .child(div().flex_1().min_w_0().truncate().child(name))
                    .child(
                        div()
                            .flex_none()
                            .max_w(gpui::px(88.0))
                            .truncate()
                            .text_size(SMALL_FONT_SIZE)
                            .text_color(theme.faint)
                            .child(summary),
                    )
            })
            .collect();

        Some(
            div()
                .flex()
                .flex_col()
                .flex_none()
                .py_1()
                .border_b_1()
                .border_color(theme.border)
                .child(
                    div()
                        .px_2()
                        .py_0p5()
                        .text_size(SMALL_FONT_SIZE)
                        .text_color(theme.faint)
                        .child("Smart Collections"),
                )
                .children(rows)
                .into_any_element(),
        )
    }

    /// Instead of the tree while there are no albums.
    fn empty(&self, has_smart_collections: bool) -> impl IntoElement + use<> {
        div()
            .flex()
            .flex_col()
            .items_start()
            .gap_2()
            .p_3()
            .text_color(theme().faint)
            .child("No albums yet.")
            .when(!has_smart_collections, |el| {
                el.child(
                    div()
                        .text_size(SMALL_FONT_SIZE)
                        .child("Save a search in Gallery to create a smart collection."),
                )
            })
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
        let smart = self.smart_collections_section(cx);
        let has_smart = smart.is_some();
        let library = self.commands.library.read(cx);
        let count = library.album_tree().rows().len();
        let mut warnings = library.album_warnings().to_vec();
        warnings.extend(library.smart_collection_warnings().iter().cloned());
        div()
            .flex()
            .flex_col()
            .size_full()
            .children(smart)
            .when(has_smart && count > 0, |el| {
                el.child(
                    div()
                        .px_2()
                        .pt_1p5()
                        .text_size(SMALL_FONT_SIZE)
                        .text_color(theme.faint)
                        .child("Albums"),
                )
            })
            .child(if count == 0 {
                self.empty(has_smart).into_any_element()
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
