//! The gallery: the folder or album shown as a grid of thumbnails in the main area, as an
//! alternative to the editor.

mod search_bar;
mod size_slider;

use gpui::{
    AnyElement, App, ClickEvent, Context, Entity, IntoElement, KeyBinding, MouseButton, Pixels,
    Render, Role, Window, div, prelude::*, px,
};
use rohditor_catalog::marks::MarksFilter;
use rohditor_engine::catalog::CatalogSource;
use rohditor_engine::catalog::grid::GridStep;
use rohditor_engine::catalog::library::LibrarySort;

use crate::actions::{GALLERY_CONTEXT, MoveCursor, ShowEditor};
use crate::library::Library;
use crate::panels::thumbnails::{
    PhotoActivity, empty_message, filters_and_sort, summary, thumbnail_cell,
};
use crate::session::Session;
use crate::theme::{SMALL_FONT_SIZE, theme};
use crate::ui::overlays::Overlays;
use crate::ui::test_id::TestId as _;
use crate::ui::virtual_grid::{GridLayout, VirtualGridScroll, virtual_grid};
use search_bar::GallerySearchBar;

const HEADER_HEIGHT: Pixels = px(32.0);
/// The thumbnail sizes to choose from: the height of a cell. The catalog's textures are 256
/// pixels on the long edge.
const MIN_CELL: Pixels = px(96.0);
const MAX_CELL: Pixels = px(256.0);
const DEFAULT_CELL: Pixels = px(160.0);

/// The keys that move the cursor, and Enter, which opens its photo in the editor. Bound after
/// the workspace's own, so that they win while the gallery is shown.
pub fn bind_keys(cx: &mut App) {
    let context = Some(GALLERY_CONTEXT);
    cx.bind_keys([
        KeyBinding::new("left", MoveCursor(GridStep::Left), context),
        KeyBinding::new("right", MoveCursor(GridStep::Right), context),
        KeyBinding::new("up", MoveCursor(GridStep::Up), context),
        KeyBinding::new("down", MoveCursor(GridStep::Down), context),
        KeyBinding::new("home", MoveCursor(GridStep::First), context),
        KeyBinding::new("end", MoveCursor(GridStep::Last), context),
        KeyBinding::new("enter", ShowEditor, context),
    ]);
}

pub struct GalleryPanel {
    library: Entity<Library>,
    overlays: Entity<Overlays>,
    search_bar: Entity<GallerySearchBar>,
    activity: PhotoActivity,
    scroll: VirtualGridScroll,
    /// The height of a cell, as chosen with the slider.
    cell: Pixels,
    /// Whether the size slider is being dragged.
    sizing: bool,
    /// The layout of the last frame, for moving the cursor up and down.
    layout: Option<GridLayout>,
    /// The cursor is to be scrolled into view; `true` puts its row in the middle.
    reveal: Option<bool>,
    /// What was shown when the grid last followed it.
    followed: Option<Followed>,
}

/// The grid scrolls to the cursor when any of these changes.
struct Followed {
    source: CatalogSource,
    sort: LibrarySort,
    filter: MarksFilter,
}

impl GalleryPanel {
    pub fn new(
        session: &Entity<Session>,
        library: Entity<Library>,
        overlays: Entity<Overlays>,
        cx: &mut Context<Self>,
    ) -> Self {
        cx.observe(session, |panel, session, cx| {
            if panel.activity.follow(session.read(cx)) {
                cx.notify();
            }
        })
        .detach();
        cx.observe(&library, |_, _, cx| cx.notify()).detach();
        let search_bar = cx.new(|cx| GallerySearchBar::new(library.clone(), overlays.clone(), cx));
        Self {
            library,
            overlays,
            search_bar,
            activity: PhotoActivity::default(),
            scroll: VirtualGridScroll::default(),
            cell: DEFAULT_CELL,
            sizing: false,
            layout: None,
            reveal: None,
            followed: None,
        }
    }

    /// The gallery is shown from now on: at the cursor's photo, which is the open one unless
    /// another was clicked since.
    pub fn opened(&mut self, cx: &mut Context<Self>) {
        self.reveal = Some(true);
        self.layout = None;
        cx.notify();
    }

    /// Move focus into the gallery search box.
    pub fn focus_search(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.search_bar
            .update(cx, |bar, cx| bar.focus_search(window, cx));
    }

    /// Move the cursor by a key, and keep it in view.
    pub fn move_cursor(&mut self, step: GridStep, cx: &mut Context<Self>) {
        let columns = self.layout.map_or(1, |layout| layout.columns);
        let moved = self
            .library
            .update(cx, |library, cx| library.step_cursor(step, columns, cx));
        if moved.is_some() {
            self.cursor_moved(cx);
        }
    }

    /// The cursor was moved by something other than a key here: keep it in view.
    pub fn cursor_moved(&mut self, cx: &mut Context<Self>) {
        self.reveal = Some(false);
        cx.notify();
    }

    /// Show the cursor in the middle when another folder or album, order or filter is shown.
    fn follow(&mut self, cx: &Context<Self>) {
        let library = self.library.read(cx);
        let Some(source) = library.source().filter(|_| !library.scanning()) else {
            return;
        };
        let now = Followed {
            source: source.clone(),
            sort: library.sort(),
            filter: library.filter(),
        };
        let same = self.followed.as_ref().is_some_and(|last| {
            last.source.is_same_place(&now.source)
                && last.sort == now.sort
                && last.filter == now.filter
        });
        if !same {
            self.followed = Some(now);
            self.reveal = Some(true);
        }
    }

    /// Scroll the cursor into view once the grid is laid out at a width that keeps its layout.
    fn reveal(&mut self, count: usize, layout: GridLayout, cx: &mut Context<Self>) {
        let Some(middle) = self.reveal else {
            return;
        };
        let done = match self.library.read(cx).cursor_position() {
            Some(position) => self.scroll.reveal(position, count, layout, middle),
            None => self.scroll.reveal(0, count, layout, false),
        };
        // The first frames of a newly shown grid may still lay it out at another width.
        if done && self.layout == Some(layout) {
            self.reveal = None;
        } else {
            let this = cx.entity();
            cx.defer(move |cx| this.update(cx, |_, cx| cx.notify()));
        }
    }

    fn set_cell(&mut self, cell: Pixels, cx: &mut Context<Self>) {
        let cell = px(cell
            .as_f32()
            .round()
            .clamp(MIN_CELL.as_f32(), MAX_CELL.as_f32()));
        if cell != self.cell {
            self.cell = cell;
            // Keep the cursor in view as the rows reflow.
            self.reveal = Some(false);
            cx.notify();
        }
    }

    fn header(&self, cx: &Context<Self>) -> impl IntoElement + use<> {
        let library = self.library.read(cx);
        let fraction = (self.cell - MIN_CELL) / (MAX_CELL - MIN_CELL);
        div()
            .flex()
            .flex_none()
            .items_center()
            .gap_2()
            .h(HEADER_HEIGHT)
            .px_3()
            .border_b_1()
            .border_color(theme().border)
            .text_size(SMALL_FONT_SIZE)
            .children(summary(library))
            .child(div().flex_1())
            .child(size_slider::size_slider(cx.entity(), fraction))
            .children(filters_and_sort(library, &self.overlays))
    }

    /// The thumbnail at `position`. A click selects as in the filmstrip; a double click opens
    /// the photo in the editor.
    fn thumbnail(&self, position: usize, cx: &mut Context<Self>) -> Option<AnyElement> {
        let path = self.library.read(cx).photo(position)?.path.to_path_buf();
        let on_click = cx.listener(move |this, event: &ClickEvent, window, cx| {
            let modifiers = event.modifiers();
            this.library.update(cx, |library, cx| {
                library.click_shown_photo(&path, modifiers, cx)
            });
            if event.click_count() == 2 && modifiers == Default::default() {
                window.dispatch_action(Box::new(ShowEditor), cx);
            }
        });
        let photo = self.library.read(cx).photo(position)?;
        let panels = (&self.library, &self.overlays);
        let cell = thumbnail_cell(position, &photo, &self.activity, panels, on_click);
        Some(div().size_full().p(px(3.0)).child(cell).into_any_element())
    }

    fn grid(&mut self, count: usize, window: &Window, cx: &mut Context<Self>) -> AnyElement {
        let layout = self.scroll.layout(self.cell, window);
        self.reveal(count, layout, cx);
        self.layout = Some(layout);
        let visible = self.scroll.visible(count, layout, window);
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
        let sizes = (count, layout, self.cell);
        virtual_grid("gallery-grid", &self.scroll, sizes, cells, cx.entity_id()).into_any_element()
    }
}

impl Render for GalleryPanel {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = theme();
        let count = self.library.read(cx).len();
        self.follow(cx);
        let content = if count == 0 {
            div()
                .p_3()
                .text_color(theme.faint)
                .child(empty_message(self.library.read(cx)))
                .into_any_element()
        } else {
            self.grid(count, window, cx)
        };
        div()
            .id("gallery")
            .role(Role::List)
            .aria_label("Gallery")
            .flex()
            .flex_col()
            .flex_1()
            .min_w_0()
            .h_full()
            .bg(theme.panel)
            .child(self.header(cx))
            .child(self.search_bar.clone())
            .child(
                div()
                    .flex_1()
                    .min_h_0()
                    .p_1()
                    // A click on the grid leaves arrow keys to the workspace, which moves the cursor.
                    .on_mouse_down(MouseButton::Left, |_, window, _| window.prevent_default())
                    .child(content),
            )
            .test_id("gallery")
    }
}
