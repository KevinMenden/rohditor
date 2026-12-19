//! Lays out and paints a multi-line [`TextInput`]: the text wrapped into rows, the selection and
//! the cursor. It grows with its rows up to a maximum, then scrolls.

use std::ops::Range;

use gpui::{
    App, AvailableSpace, Bounds, ContentMask, Element, ElementId, ElementInputHandler, Entity,
    GlobalElementId, InspectorElementId, LayoutId, PaintQuad, Pixels, Point, SharedString, Style,
    TextAlign, TextRun, Window, WindowTextSystem, WrappedLine, fill, point, px, relative, size,
};

use super::element::{CURSOR_WIDTH, shaped_text};
use super::{Layout, TextInput};
use crate::theme::theme;

/// How many rows a multi-line input shows: it starts at `min` and grows up to `max`.
#[derive(Clone, Copy, Debug)]
pub struct Rows {
    pub min: usize,
    pub max: usize,
}

/// The text wrapped into rows at one width. Offsets are bytes into the whole text, and positions
/// are relative to the top left of the first row.
#[derive(Default)]
pub struct Wrapped {
    /// One per line of the text, each wrapped into one or more rows.
    lines: Vec<WrappedLine>,
    /// Where each line starts in the text.
    starts: Vec<usize>,
    line_height: Pixels,
}

impl Wrapped {
    pub(crate) fn shape(
        text: &SharedString,
        runs: &[TextRun],
        font_size: Pixels,
        width: Pixels,
        line_height: Pixels,
        text_system: &WindowTextSystem,
    ) -> Self {
        let lines = text_system
            .shape_text(text.clone(), font_size, runs, Some(width), None)
            .map(|lines| lines.into_vec())
            .unwrap_or_default();
        let breaks = text.match_indices('\n').map(|(at, _)| at + 1);
        Self {
            lines,
            starts: std::iter::once(0).chain(breaks).collect(),
            line_height,
        }
    }

    pub const fn line_height(&self) -> Pixels {
        self.line_height
    }

    /// How many rows the text takes.
    fn rows(&self) -> usize {
        self.lines.iter().map(rows_in).sum()
    }

    pub(crate) fn height(&self) -> Pixels {
        self.line_height * self.rows() as f32
    }

    pub(crate) fn paint(&self, mut origin: Point<Pixels>, window: &mut Window, cx: &mut App) {
        for line in &self.lines {
            // Fails only when the glyph atlas cannot grow.
            let _ = line.paint(origin, self.line_height, TextAlign::Left, None, window, cx);
            origin.y += self.line_height * rows_in(line) as f32;
        }
    }

    /// The line holding `offset`, and the row that line starts on.
    fn line_at(&self, offset: usize) -> (usize, usize) {
        let line = self.starts.partition_point(|&start| start <= offset);
        let line = line
            .saturating_sub(1)
            .min(self.lines.len().saturating_sub(1));
        (line, self.lines[..line].iter().map(rows_in).sum())
    }

    /// Where the cursor goes for `offset`: the top left of its place in its row.
    pub fn position(&self, offset: usize) -> Point<Pixels> {
        let (line, row) = self.line_at(offset);
        let Some(wrapped) = self.lines.get(line) else {
            return Point::default();
        };
        let at = wrapped
            .position_for_index(offset - self.starts[line], self.line_height)
            .unwrap_or_default();
        point(at.x, at.y + self.line_height * row as f32)
    }

    /// The offset closest to `position`: the start above the text, the end below it.
    pub fn offset_at(&self, position: Point<Pixels>) -> usize {
        if position.y < px(0.0) {
            return 0;
        }
        let wanted = (position.y / self.line_height).floor() as usize;
        let mut row = 0;
        for (line, wrapped) in self.lines.iter().enumerate() {
            let rows = rows_in(wrapped);
            if wanted < row + rows {
                // The middle of the row, as GPUI finds the row by dividing by the line height.
                let y = self.line_height * ((wanted - row) as f32 + 0.5);
                let at = wrapped.closest_index_for_position(point(position.x, y), self.line_height);
                return self.starts[line] + at.unwrap_or_else(|end| end);
            }
            row += rows;
        }
        self.end()
    }

    fn end(&self) -> usize {
        let last = self.lines.len().saturating_sub(1);
        self.starts.get(last).copied().unwrap_or(0) + self.lines.get(last).map_or(0, |l| l.len())
    }

    /// Rectangles covering `selection`, one per row it touches, relative to the first row.
    pub(crate) fn selection(&self, selection: &Range<usize>) -> Vec<Bounds<Pixels>> {
        let mut rectangles = Vec::new();
        let mut row = 0;
        for (wrapped, &start) in self.lines.iter().zip(&self.starts) {
            let layout = &wrapped.unwrapped_layout;
            let mut ends: Vec<usize> = wrapped
                .wrap_boundaries()
                .iter()
                .map(|boundary| wrapped.runs()[boundary.run_ix].glyphs[boundary.glyph_ix].index)
                .collect();
            ends.push(wrapped.len());
            let mut row_start = 0;
            for (index, &row_end) in ends.iter().enumerate() {
                let from = selection.start.saturating_sub(start).max(row_start);
                let to = selection.end.saturating_sub(start).min(row_end);
                // A selected line break shows as a little room after the row.
                let last_row = index + 1 == ends.len();
                let takes_break = last_row && selection.end > start + row_end;
                if from < to || (from == to && takes_break && selection.start <= start + row_end) {
                    let left = layout.x_for_index(row_start);
                    let x = layout.x_for_index(from) - left;
                    let mut width = layout.x_for_index(to) - left - x;
                    if takes_break {
                        width += px(4.0);
                    }
                    let y = self.line_height * (row + index) as f32;
                    rectangles.push(Bounds::new(point(x, y), size(width, self.line_height)));
                }
                row_start = row_end;
            }
            row += ends.len();
        }
        rectangles
    }
}

fn rows_in(line: &WrappedLine) -> usize {
    line.wrap_boundaries().len() + 1
}

pub struct LinesElement {
    pub input: Entity<TextInput>,
}

pub struct Prepared {
    wrapped: Wrapped,
    /// Where the first row starts, above the bounds when it is scrolled.
    origin: Point<Pixels>,
    selection: Vec<PaintQuad>,
    cursor: PaintQuad,
}

impl Element for LinesElement {
    type RequestLayoutState = ();
    type PrepaintState = Prepared;

    fn id(&self) -> Option<ElementId> {
        None
    }

    fn source_location(&self) -> Option<&'static std::panic::Location<'static>> {
        None
    }

    fn request_layout(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        window: &mut Window,
        cx: &mut App,
    ) -> (LayoutId, ()) {
        let input = self.input.read(cx);
        let rows = input.rows.unwrap_or(Rows { min: 1, max: 1 });
        let (text, runs, font_size) = shaped_text(input, window);
        let line_height = window.line_height();
        let mut style = Style::default();
        style.size.width = relative(1.0).into();
        let measure = move |known: gpui::Size<Option<Pixels>>,
                            available: gpui::Size<AvailableSpace>,
                            window: &mut Window,
                            _: &mut App| {
            let width = known.width.unwrap_or(match available.width {
                AvailableSpace::Definite(width) => width,
                _ => px(0.0),
            });
            let wrap = (width - CURSOR_WIDTH).max(px(1.0));
            let shaped = Wrapped::shape(
                &text,
                &runs,
                font_size,
                wrap,
                line_height,
                window.text_system(),
            );
            size(
                width,
                line_height * shaped.rows().clamp(rows.min, rows.max) as f32,
            )
        };
        (window.request_measured_layout(style, measure), ())
    }

    fn prepaint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        (): &mut (),
        window: &mut Window,
        cx: &mut App,
    ) -> Prepared {
        let theme = theme();
        let input = self.input.read(cx);
        let (text, runs, font_size) = shaped_text(input, window);
        let line_height = window.line_height();
        let wrap = (bounds.size.width - CURSOR_WIDTH).max(px(1.0));
        let wrapped = Wrapped::shape(
            &text,
            &runs,
            font_size,
            wrap,
            line_height,
            window.text_system(),
        );
        let buffer = &input.buffer;
        let cursor = if buffer.text().is_empty() {
            Point::default()
        } else {
            wrapped.position(buffer.cursor())
        };
        // After an edit or a move, scroll just far enough to show the cursor; otherwise keep
        // where the wheel left it.
        let mut scroll = input.scroll_y;
        if input.reveal_cursor {
            scroll = scroll
                .max(cursor.y + line_height - bounds.size.height)
                .min(cursor.y);
        }
        let furthest = (wrapped.height() - bounds.size.height).max(px(0.0));
        let scroll = scroll.min(furthest).max(px(0.0));
        let origin = point(bounds.left(), bounds.top() - scroll);
        let selection = if buffer.text().is_empty() {
            Vec::new()
        } else {
            wrapped.selection(&buffer.selection())
        };
        let selection = selection
            .into_iter()
            .map(|rectangle| {
                fill(
                    Bounds::new(rectangle.origin + origin, rectangle.size),
                    theme.fill,
                )
            })
            .collect();
        let cursor = fill(
            Bounds::new(cursor + origin, size(CURSOR_WIDTH, line_height)),
            theme.accent,
        );
        self.input.update(cx, |input, _| {
            input.scroll_y = scroll;
            input.reveal_cursor = false;
            input.overflows = furthest > px(0.0);
        });
        Prepared {
            wrapped,
            origin,
            selection,
            cursor,
        }
    }

    fn paint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        (): &mut (),
        prepared: &mut Prepared,
        window: &mut Window,
        cx: &mut App,
    ) {
        let focus = self.input.read(cx).focus.clone();
        window.handle_input(
            &focus,
            ElementInputHandler::new(bounds, self.input.clone()),
            cx,
        );
        let focused = focus.is_focused(window);
        let wrapped = std::mem::take(&mut prepared.wrapped);
        let line_height = wrapped.line_height();
        window.with_content_mask(Some(ContentMask { bounds }), |window| {
            if focused {
                for quad in &prepared.selection {
                    window.paint_quad(quad.clone());
                }
            }
            let mut origin = prepared.origin;
            for line in &wrapped.lines {
                // Fails only when the glyph atlas cannot grow.
                let _ = line.paint(origin, line_height, TextAlign::Left, None, window, cx);
                origin.y += line_height * rows_in(line) as f32;
            }
            if focused {
                window.paint_quad(prepared.cursor.clone());
            }
        });
        let origin = prepared.origin;
        self.input.update(cx, |input, _| {
            input.layout = Some(Layout::Lines(wrapped, Bounds::new(origin, bounds.size)));
        });
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use gpui::{TextSystem, font};
    use gpui_renderer_wgpu::CosmicTextSystem;

    use super::*;

    const TEXT: &str = "ab\n\ncd ef";
    const LINE_HEIGHT: Pixels = px(20.0);

    fn shaped(width: Pixels) -> Wrapped {
        let fonts = TextSystem::new(Arc::new(CosmicTextSystem::new("Noto Sans")));
        let text_system = WindowTextSystem::new(Arc::new(fonts));
        let run = TextRun {
            len: TEXT.len(),
            font: font("Noto Sans"),
            color: gpui::black(),
            background_color: None,
            underline: None,
            strikethrough: None,
        };
        let text = SharedString::new_static(TEXT);
        Wrapped::shape(&text, &[run], px(14.0), width, LINE_HEIGHT, &text_system)
    }

    /// The text wrapped so that "ef" goes to a row of its own: rows "ab", "", "cd ", "ef".
    fn wrapped() -> Wrapped {
        let wide = shaped(px(10_000.0));
        assert_eq!(wide.rows(), 3);
        // Room for "cd e" but not "cd ef".
        let narrow = wide.lines[2].unwrapped_layout.x_for_index(4);
        assert!(narrow > px(0.0), "no font to shape with");
        shaped(narrow)
    }

    #[test]
    fn positions_and_offsets_round_trip_across_lines_and_wrapped_rows() {
        let wrapped = wrapped();
        assert_eq!(wrapped.rows(), 4);
        assert_eq!(wrapped.height(), LINE_HEIGHT * 4.0);
        // The empty line, and the "f" on the wrapped row.
        assert_eq!(wrapped.position(3), point(px(0.0), LINE_HEIGHT));
        assert_eq!(wrapped.position(9).y, LINE_HEIGHT * 3.0);
        for offset in [0, 1, 2, 3, 4, 5, 6, 8, 9] {
            let at = wrapped.position(offset);
            let middle = point(at.x, at.y + LINE_HEIGHT / 2.0);
            assert_eq!(
                wrapped.offset_at(middle),
                offset,
                "offset {offset} at {at:?}"
            );
        }
        assert_eq!(wrapped.offset_at(point(px(0.0), px(-5.0))), 0);
        assert_eq!(
            wrapped.offset_at(point(px(0.0), LINE_HEIGHT * 9.0)),
            TEXT.len()
        );
    }

    #[test]
    fn a_selection_covers_each_row_it_touches_and_its_line_breaks() {
        let wrapped = wrapped();
        assert_eq!(wrapped.selection(&(0..TEXT.len())).len(), 4);
        // Only the "b".
        let b = wrapped.selection(&(1..2));
        assert_eq!(b.len(), 1);
        assert!(b[0].origin.x > px(0.0) && b[0].origin.y == px(0.0));
        // The break after "ab" and the empty line's break: a little room on the first two rows.
        let breaks = wrapped.selection(&(2..4));
        assert_eq!(breaks.len(), 2);
        assert_eq!(breaks[1].origin, point(px(0.0), LINE_HEIGHT));
        assert_eq!(breaks[1].size.width, px(4.0));
        assert!(wrapped.selection(&(5..5)).is_empty());
    }
}
