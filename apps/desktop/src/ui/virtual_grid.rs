//! A vertically scrolled grid of many equally large cells, which lays out only the rows on
//! screen.
//!
//! As many columns fit as cells of the size asked for, and the cells stretch to fill the width.
//! GPUI's `uniform_list` needs its row count before it knows its width, which decides the
//! count here, so the grid measures itself like [`super::virtual_row`] does.

use std::ops::Range;

use gpui::{
    AnyElement, App, Bounds, Div, ElementId, EntityId, Pixels, ScrollHandle, Size, Stateful,
    Window, canvas, div, point, prelude::*, px, size,
};

/// Where the grid is scrolled to, and how wide it was. Kept by the view that shows the grid.
#[derive(Default)]
pub struct VirtualGridScroll(ScrollHandle);

/// How the cells are laid out.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct GridLayout {
    pub columns: usize,
    pub cell: Size<Pixels>,
}

impl VirtualGridScroll {
    /// The layout of cells of about `cell` square. Until the grid was laid out once, the
    /// window's width stands in for its own.
    pub fn layout(&self, cell: Pixels, window: &Window) -> GridLayout {
        let bounds = self.0.bounds();
        let width = if bounds == Bounds::default() {
            window.viewport_size().width
        } else {
            bounds.size.width
        };
        grid_layout(width, cell)
    }

    /// The cells that may be on screen. The grid is at most as high as the window, which holds
    /// also when its own height is about to change.
    pub fn visible(&self, count: usize, layout: GridLayout, window: &Window) -> Range<usize> {
        let scrolled = -self.0.offset().y.as_f32();
        let height = window.viewport_size().height.as_f32();
        let row = layout.cell.height.as_f32();
        visible_cells(count, layout.columns, row, scrolled, height)
    }

    /// Scroll to show the cell at `index`: as little as needed, or so that its row is in the
    /// middle. Returns whether it could: not before the grid was laid out once.
    pub fn reveal(&self, index: usize, count: usize, layout: GridLayout, middle: bool) -> bool {
        let bounds = self.0.bounds();
        if bounds == Bounds::default() {
            return false;
        }
        let view = View {
            count,
            columns: layout.columns,
            row: layout.cell.height.as_f32(),
            height: bounds.size.height.as_f32(),
        };
        let scrolled = -self.0.offset().y.as_f32();
        let scrolled = scroll_to_show(index, view, scrolled, middle);
        self.0.set_offset(point(px(0.0), px(-scrolled)));
        true
    }
}

/// The grid, as large as its parent, with the cells that [`VirtualGridScroll::visible`] asked
/// for. Once the grid is laid out at a width that calls for another layout than `layout`, the
/// view `owner` is told to render again.
pub fn virtual_grid(
    id: impl Into<ElementId>,
    scroll: &VirtualGridScroll,
    (count, layout, cell): (usize, GridLayout, Pixels),
    cells: impl IntoIterator<Item = (usize, AnyElement)>,
    owner: EntityId,
) -> Stateful<Div> {
    let place = |(index, content): (usize, AnyElement)| {
        let (row, column) = (index / layout.columns, index % layout.columns);
        div()
            .absolute()
            .left(layout.cell.width * column as f32)
            .top(layout.cell.height * row as f32)
            .w(layout.cell.width)
            .h(layout.cell.height)
            .child(content)
    };
    let rows = count.div_ceil(layout.columns);
    let measure = canvas(
        move |bounds, _, cx: &mut App| {
            if grid_layout(bounds.size.width, cell) != layout {
                cx.defer(move |cx| cx.notify(owner));
            }
        },
        |_, (), _, _| {},
    )
    .absolute()
    .top_0()
    .left_0()
    .size_full();
    div()
        .id(id)
        .relative()
        .size_full()
        .overflow_y_scroll()
        .track_scroll(&scroll.0)
        .child(measure)
        .child(
            div()
                .relative()
                .w_full()
                .h(layout.cell.height * rows as f32)
                .children(cells.into_iter().map(place)),
        )
}

/// As many columns as cells of `cell` fit into `width`, at least one, sharing it evenly.
fn grid_layout(width: Pixels, cell: Pixels) -> GridLayout {
    let (width, cell) = (width.as_f32(), cell.as_f32());
    let columns = ((width / cell).floor() as usize).max(1);
    let stretched = if width > 0.0 {
        width / columns as f32
    } else {
        cell
    };
    GridLayout {
        columns,
        cell: size(px(stretched), px(cell)),
    }
}

fn visible_cells(
    count: usize,
    columns: usize,
    row: f32,
    scrolled: f32,
    height: f32,
) -> Range<usize> {
    let rows = count.div_ceil(columns);
    // The content may have become shorter than what is scrolled to.
    let scrolled = scrolled.min(rows as f32 * row - height).max(0.0);
    let first = (scrolled / row).floor() as usize;
    let last = ((scrolled + height) / row).ceil() as usize;
    (first * columns).min(count)..(last * columns).min(count)
}

/// What [`scroll_to_show`] needs to know of the grid.
#[derive(Clone, Copy)]
struct View {
    count: usize,
    columns: usize,
    /// The height of a row.
    row: f32,
    /// The height of the grid.
    height: f32,
}

fn scroll_to_show(index: usize, view: View, scrolled: f32, middle: bool) -> f32 {
    let top = (index / view.columns) as f32 * view.row;
    let longest = (view.count.div_ceil(view.columns) as f32 * view.row - view.height).max(0.0);
    let scrolled = if middle {
        top + (view.row - view.height) / 2.0
    } else {
        // The top of the row wins where there is no room for all of it.
        scrolled.max(top + view.row - view.height).min(top)
    };
    scrolled.clamp(0.0, longest)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn columns_fill_the_width_and_there_is_always_one() {
        let layout = grid_layout(px(1000.0), px(160.0));
        assert_eq!(layout.columns, 6);
        assert_eq!(layout.cell, size(px(1000.0 / 6.0), px(160.0)));
        let narrow = grid_layout(px(100.0), px(160.0));
        assert_eq!(narrow.columns, 1);
        assert_eq!(narrow.cell.width, px(100.0));
        assert_eq!(grid_layout(px(0.0), px(160.0)).cell.width, px(160.0));
    }

    #[test]
    fn the_rows_on_screen_are_laid_out_whole() {
        // Rows of 4 cells, 10 high; 3.5 rows shown.
        assert_eq!(visible_cells(100, 4, 10.0, 0.0, 35.0), 0..16);
        assert_eq!(visible_cells(100, 4, 10.0, 25.0, 35.0), 8..24);
        assert_eq!(visible_cells(6, 4, 10.0, 0.0, 35.0), 0..6);
        assert_eq!(visible_cells(0, 4, 10.0, 0.0, 35.0), 0..0);
    }

    #[test]
    fn scrolling_beyond_the_end_shows_the_last_rows() {
        // 25 rows; the last is not full.
        assert_eq!(visible_cells(99, 4, 10.0, 5000.0, 35.0), 84..99);
        assert_eq!(visible_cells(99, 4, 10.0, -30.0, 35.0), 0..16);
    }

    #[test]
    fn a_cell_is_revealed_without_moving_if_its_row_shows() {
        // 30 cells in rows of 3: 10 rows of 10, 35 shown.
        let view = View {
            count: 30,
            columns: 3,
            row: 10.0,
            height: 35.0,
        };
        let show = |index, scrolled| scroll_to_show(index, view, scrolled, false);
        assert_eq!(show(7, 15.0), 15.0, "row 2 shows");
        assert_eq!(show(3, 15.0), 10.0, "row 1 is cut off at the top");
        assert_eq!(show(14, 15.0), 15.0, "row 4 ends at 50");
        assert_eq!(show(16, 15.0), 25.0, "row 5 is cut off at the bottom");
        assert_eq!(show(29, 0.0), 65.0, "the end");
        assert_eq!(show(0, 40.0), 0.0);
    }

    #[test]
    fn a_cell_is_revealed_in_the_middle_within_the_content() {
        let view = View {
            count: 30,
            columns: 3,
            row: 10.0,
            height: 35.0,
        };
        let middle = |index| scroll_to_show(index, view, 0.0, true);
        assert_eq!(middle(15), 37.5);
        assert_eq!(middle(1), 0.0);
        assert_eq!(middle(29), 65.0);
        let short = View { count: 4, ..view };
        assert_eq!(scroll_to_show(3, short, 0.0, true), 0.0);
    }
}
