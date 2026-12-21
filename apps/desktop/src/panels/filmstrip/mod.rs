//! Bottom dock: the thumbnails of the folder or album shown.

mod scrollbar;

use std::path::PathBuf;

use gpui::{
    AnyElement, ClickEvent, Context, Entity, IntoElement, MouseButton, Pixels, Render, Role,
    Window, div, prelude::*, px,
};
use rohditor_catalog::marks::MarksFilter;
use rohditor_engine::catalog::CatalogSource;
use rohditor_engine::catalog::library::LibrarySort;

use crate::actions::ToggleFilmstrip;
use crate::assets::Icon;
use crate::library::Library;
use crate::panels::thumbnails::{
    PhotoActivity, empty_message, filters_and_sort, summary, thumbnail_cell,
};
use crate::session::Session;
use crate::theme::{FILMSTRIP_HEIGHT, SMALL_FONT_SIZE, theme};
use crate::ui::button::command_button;
use crate::ui::overlays::Overlays;
use crate::ui::test_id::TestId as _;
use crate::ui::virtual_row::{VirtualRowScroll, virtual_row};

const HEADER_HEIGHT: Pixels = px(28.0);
/// The distance from one thumbnail to the next.
const CELL_WIDTH: Pixels = px(126.0);

pub struct FilmstripPanel {
    session: Entity<Session>,
    library: Entity<Library>,
    overlays: Entity<Overlays>,
    activity: PhotoActivity,
    scroll: VirtualRowScroll,
    scrollbar: scrollbar::Scrollbar,
    /// What the row was last scrolled for.
    revealed: Option<Revealed>,
}

/// The row scrolls to the open photo when any of these changes.
struct Revealed {
    open: Option<PathBuf>,
    sort: LibrarySort,
    filter: MarksFilter,
    source: CatalogSource,
}

impl FilmstripPanel {
    pub fn new(
        session: Entity<Session>,
        library: Entity<Library>,
        overlays: Entity<Overlays>,
        cx: &mut Context<Self>,
    ) -> Self {
        cx.observe(&session, |panel, session, cx| {
            if panel.activity.follow(session.read(cx)) {
                cx.notify();
            }
        })
        .detach();
        cx.observe(&library, |_, _, cx| cx.notify()).detach();
        Self {
            session,
            library,
            overlays,
            activity: PhotoActivity::default(),
            scroll: VirtualRowScroll::default(),
            scrollbar: scrollbar::Scrollbar::default(),
            revealed: None,
        }
    }

    /// The panel is shown from now on.
    pub fn opened(&mut self, cx: &mut Context<Self>) {
        self.revealed = None;
        cx.notify();
    }

    /// Scroll to the open photo if it, the order or what is shown changed.
    fn follow(&mut self, cx: &mut Context<Self>) {
        let library = self.library.read(cx);
        let Some(source) = library.source().filter(|_| !library.scanning()) else {
            return;
        };
        let open = self.activity.open().map(PathBuf::from);
        let last = self.revealed.as_ref();
        let same_source = last.is_some_and(|last| last.source.is_same_place(source));
        if same_source
            && last.is_some_and(|last| {
                last.open == open && last.sort == library.sort() && last.filter == library.filter()
            })
        {
            return;
        }
        let done = match open.as_deref().and_then(|open| library.position(open)) {
            Some(position) => self.scroll.reveal(position, library.len(), CELL_WIDTH),
            None => {
                if !same_source {
                    self.scroll.to_start();
                }
                true
            }
        };
        if done {
            self.revealed = Some(Revealed {
                open,
                sort: library.sort(),
                filter: library.filter(),
                source: source.clone(),
            });
        } else {
            // Again once the row was laid out.
            let this = cx.entity();
            cx.defer(move |cx| this.update(cx, |_, cx| cx.notify()));
        }
    }

    fn header(&self, cx: &Context<Self>) -> impl IntoElement + use<> {
        let library = self.library.read(cx);
        div()
            .flex()
            .flex_none()
            .items_center()
            .gap_2()
            .h(HEADER_HEIGHT)
            .pl_3()
            .pr_1()
            .text_size(SMALL_FONT_SIZE)
            .children(summary(library))
            .child(div().flex_1())
            .children(filters_and_sort(library, &self.overlays))
            .child(command_button(
                "close-filmstrip",
                Icon::Close,
                ToggleFilmstrip,
                true,
            ))
    }

    /// The thumbnail at `position`; a click selects the photo and, without Shift or the
    /// secondary key, opens it.
    fn thumbnail(&self, position: usize, cx: &mut Context<Self>) -> Option<AnyElement> {
        let path = self.library.read(cx).photo(position)?.path.to_path_buf();
        let on_click = cx.listener(move |this, event: &ClickEvent, _, cx| {
            let open = this.library.update(cx, |library, cx| {
                library.click_shown_photo(&path, event.modifiers(), cx)
            });
            if open {
                let path = path.clone();
                this.session
                    .update(cx, |session, cx| session.open_file(path, cx));
            }
        });
        let photo = self.library.read(cx).photo(position)?;
        let panels = (&self.library, &self.overlays);
        let cell = thumbnail_cell(position, &photo, &self.activity, panels, on_click);
        let padded = div().size_full().px(px(2.0)).pb_1().child(cell);
        Some(padded.into_any_element())
    }

    fn strip(
        &self,
        count: usize,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let visible = self.scroll.visible(count, CELL_WIDTH, window);
        // Deferred: the library must not change while the panel renders.
        let library = self.library.clone();
        cx.defer(move |cx| {
            library.update(cx, |library, cx| {
                library.set_visible(Some((visible.start, visible.end)), cx);
            });
        });
        let cells: Vec<_> = visible
            .filter_map(|position| Some((position, self.thumbnail(position, cx)?)))
            .collect();
        virtual_row(
            "thumbnails",
            &self.scroll,
            count,
            CELL_WIDTH,
            cells,
            cx.entity_id(),
        )
    }
}

impl Render for FilmstripPanel {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = theme();
        let count = self.library.read(cx).len();
        self.follow(cx);
        let geometry = scrollbar::current(self, self.scroll.viewport_width(), cx);
        if geometry.is_none() {
            self.scrollbar.cancel();
        }
        let scrollbar = scrollbar::view(cx.entity(), geometry, self.scrollbar.is_dragging());
        div()
            .id("filmstrip")
            .role(Role::List)
            .aria_label("Filmstrip")
            // A click leaves the arrow keys to the photo.
            .on_mouse_down(MouseButton::Left, |_, window, _| window.prevent_default())
            .relative()
            .flex()
            .flex_col()
            .w_full()
            .h(FILMSTRIP_HEIGHT)
            .bg(theme.panel)
            .border_t_1()
            .border_color(theme.border)
            .child(self.header(cx))
            .child(
                div()
                    .flex()
                    .flex_col()
                    .flex_1()
                    .min_h_0()
                    .child(div().flex_1().min_h_0().child(if count == 0 {
                        div()
                            .px_3()
                            .py_1()
                            .text_color(theme.faint)
                            .child(empty_message(self.library.read(cx)))
                            .into_any_element()
                    } else {
                        self.strip(count, window, cx).into_any_element()
                    }))
                    .when(count > 0, |body| body.child(scrollbar)),
            )
            .test_id("filmstrip")
    }
}
