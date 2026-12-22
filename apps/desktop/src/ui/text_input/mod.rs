//! Text input with selection, clipboard and input methods: one line, or several wrapped rows
//! with [`TextInput::multiline`].
//!
//! Enter, Escape and the vertical arrows are left to the view around it, as the actions of
//! [`crate::ui::keys`]. A multi-line input takes the arrows itself, and Shift+Enter starts a new
//! line.

mod buffer;
mod element;
mod lines;
pub(crate) use lines::Wrapped;

use std::ops::Range;

use gpui::{
    App, Bounds, ClipboardItem, Context, CursorStyle, EntityInputHandler, EventEmitter,
    FocusHandle, Focusable, IntoElement, MouseButton, MouseDownEvent, MouseMoveEvent, Pixels,
    Point, Render, Role, ScrollEvent, ShapedLine, SharedString, UTF16Selection, Window, actions,
    div, point, prelude::*, px,
};

use buffer::Buffer;
use element::TextElement;
use lines::{LinesElement, Rows};

actions!(
    text_input,
    [
        Backspace,
        Delete,
        Left,
        Right,
        SelectLeft,
        SelectRight,
        SelectAll,
        Home,
        End,
        SelectHome,
        SelectEnd,
        Paste,
        Cut,
        Copy,
        Newline,
        Up,
        Down,
        SelectUp,
        SelectDown,
    ]
);

pub const CONTEXT: &str = "TextInput";
/// The keys of a multi-line input only: new lines and moving between rows.
pub const MULTILINE_CONTEXT: &str = "TextInput && multiline";

/// The text was edited.
pub struct Changed;

pub struct TextInput {
    focus: FocusHandle,
    label: SharedString,
    placeholder: SharedString,
    buffer: Buffer,
    /// How many rows a multi-line input shows; `None` for one line.
    rows: Option<Rows>,
    /// The last painted text and where it was.
    layout: Option<Layout>,
    /// How far the line is moved left to show the cursor.
    scroll: Pixels,
    /// How far the rows of a multi-line input are moved up.
    scroll_y: Pixels,
    /// A multi-line input scrolls to the cursor at its next paint.
    reveal_cursor: bool,
    /// A multi-line input has more rows than it shows.
    overflows: bool,
    selecting: bool,
}

/// The last painted text, and where its first line starts and how much room it had.
enum Layout {
    Line(Box<ShapedLine>, Bounds<Pixels>),
    Lines(Wrapped, Bounds<Pixels>),
}

impl EventEmitter<Changed> for TextInput {}

impl Focusable for TextInput {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

impl TextInput {
    /// Starts with `text` selected. `label` names it to assistive technology.
    pub fn new(
        label: impl Into<SharedString>,
        placeholder: impl Into<SharedString>,
        text: String,
        cx: &mut Context<Self>,
    ) -> Self {
        Self {
            focus: cx.focus_handle().tab_stop(true),
            label: label.into(),
            placeholder: placeholder.into(),
            buffer: Buffer::new(text, false),
            rows: None,
            layout: None,
            scroll: px(0.0),
            scroll_y: px(0.0),
            reveal_cursor: false,
            overflows: false,
            selecting: false,
        }
    }

    /// Wrap the text into rows: it shows `min_rows` and grows up to `max_rows`, then scrolls.
    pub fn multiline(mut self, min_rows: usize, max_rows: usize) -> Self {
        assert!(
            0 < min_rows && min_rows <= max_rows,
            "rows from {min_rows} to {max_rows}"
        );
        self.rows = Some(Rows {
            min: min_rows,
            max: max_rows,
        });
        self.buffer = Buffer::new(self.text().to_owned(), true);
        self
    }

    pub fn set_placeholder(
        &mut self,
        placeholder: impl Into<SharedString>,
        cx: &mut Context<Self>,
    ) {
        self.placeholder = placeholder.into();
        cx.notify();
    }

    pub fn text(&self) -> &str {
        self.buffer.text()
    }

    pub const fn cursor(&self) -> usize {
        self.buffer.cursor()
    }

    pub fn clear(&mut self, cx: &mut Context<Self>) {
        self.set_text(String::new(), cx);
    }

    /// Replace everything, with `text` selected.
    pub fn set_text(&mut self, text: String, cx: &mut Context<Self>) {
        self.buffer = Buffer::new(text, self.rows.is_some());
        cx.emit(Changed);
        cx.notify();
    }

    /// Replace a UTF-8 byte `range` with `text` and place the cursor after the replacement.
    pub fn replace_range(&mut self, range: Range<usize>, text: &str, cx: &mut Context<Self>) {
        self.edit(Some(range), text, cx);
    }

    /// Insert `text` at the cursor (replacing the selection, if any).
    pub fn insert(&mut self, text: &str, cx: &mut Context<Self>) {
        self.edit(None, text, cx);
    }

    fn edit(&mut self, range: Option<Range<usize>>, text: &str, cx: &mut Context<Self>) {
        self.buffer.replace(range, text);
        self.reveal_cursor = true;
        cx.emit(Changed);
        cx.notify();
    }

    fn move_to(&mut self, offset: usize, cx: &mut Context<Self>) {
        self.buffer.move_to(offset);
        self.reveal_cursor = true;
        cx.notify();
    }

    fn select_to(&mut self, offset: usize, cx: &mut Context<Self>) {
        self.buffer.select_to(offset);
        self.reveal_cursor = true;
        cx.notify();
    }

    /// Where the cursor's line starts; the whole text is one line in a single-line input.
    fn line_start(&self) -> usize {
        let before = &self.text()[..self.buffer.cursor()];
        before.rfind('\n').map_or(0, |at| at + 1)
    }

    fn line_end(&self) -> usize {
        let cursor = self.buffer.cursor();
        let after = &self.text()[cursor..];
        after.find('\n').map_or(self.text().len(), |at| cursor + at)
    }

    /// The offset `rows` rows below the cursor (above when negative), at the same x: the start
    /// above the first row and the end below the last.
    fn row_away(&self, rows: f32) -> usize {
        let cursor = self.buffer.cursor();
        let Some(Layout::Lines(wrapped, _)) = &self.layout else {
            return cursor;
        };
        let at = wrapped.position(cursor);
        let y = at.y + wrapped.line_height() * (rows + 0.5);
        wrapped.offset_at(point(at.x, y))
    }

    fn scroll_rows(&mut self, event: &ScrollEvent, window: &mut Window, cx: &mut Context<Self>) {
        if self.overflows {
            cx.stop_propagation();
            self.scroll_y -= event.delta.pixel_delta(window.line_height()).y;
            cx.notify();
        }
    }

    fn backspace(&mut self, _: &Backspace, _: &mut Window, cx: &mut Context<Self>) {
        if self.buffer.selection().is_empty() {
            self.buffer.select_to(self.buffer.previous());
        }
        self.edit(None, "", cx);
    }

    fn delete(&mut self, _: &Delete, _: &mut Window, cx: &mut Context<Self>) {
        if self.buffer.selection().is_empty() {
            self.buffer.select_to(self.buffer.next());
        }
        self.edit(None, "", cx);
    }

    fn paste(&mut self, _: &Paste, _: &mut Window, cx: &mut Context<Self>) {
        if let Some(text) = cx.read_from_clipboard().and_then(|item| item.text()) {
            self.edit(None, &text, cx);
        }
    }

    fn copy(&mut self, _: &Copy, _: &mut Window, cx: &mut Context<Self>) {
        let selected = self.buffer.selected_text();
        if !selected.is_empty() {
            cx.write_to_clipboard(ClipboardItem::new_string(selected.to_owned()));
        }
    }

    fn cut(&mut self, _: &Cut, window: &mut Window, cx: &mut Context<Self>) {
        if !self.buffer.selection().is_empty() {
            self.copy(&Copy, window, cx);
            self.edit(None, "", cx);
        }
    }

    fn offset_at(&self, position: Point<Pixels>) -> usize {
        match &self.layout {
            // An empty input shows its placeholder.
            _ if self.text().is_empty() => 0,
            Some(Layout::Line(line, bounds)) => {
                line.closest_index_for_x(position.x - bounds.left())
            }
            Some(Layout::Lines(wrapped, bounds)) => wrapped.offset_at(position - bounds.origin),
            None => 0,
        }
    }

    fn mouse_down(&mut self, event: &MouseDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        // Stopping the event also stops GPUI's own focus-on-click, which runs after this.
        window.focus(&self.focus, cx);
        cx.stop_propagation();
        let offset = self.offset_at(event.position);
        if event.click_count > 1 {
            self.buffer.select(0..self.text().len());
            cx.notify();
        } else if event.modifiers.shift {
            self.select_to(offset, cx);
        } else {
            self.selecting = true;
            self.move_to(offset, cx);
        }
    }

    fn mouse_move(&mut self, event: &MouseMoveEvent, _: &mut Window, cx: &mut Context<Self>) {
        self.selecting &= event.dragging();
        if self.selecting {
            self.select_to(self.offset_at(event.position), cx);
        }
    }

    fn mouse_up(&mut self) {
        self.selecting = false;
    }
}

/// What the platform's input methods use.
impl EntityInputHandler for TextInput {
    fn text_for_range(
        &mut self,
        range: Range<usize>,
        actual: &mut Option<Range<usize>>,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<String> {
        let range = self.buffer.range_from_utf16(&range);
        *actual = Some(self.buffer.range_to_utf16(&range));
        self.text().get(range).map(str::to_owned)
    }

    fn selected_text_range(
        &mut self,
        _: bool,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<UTF16Selection> {
        Some(UTF16Selection {
            range: self.buffer.range_to_utf16(&self.buffer.selection()),
            reversed: self.buffer.reversed(),
        })
    }

    fn marked_text_range(&self, _: &mut Window, _: &mut Context<Self>) -> Option<Range<usize>> {
        let marked = self.buffer.marked()?;
        Some(self.buffer.range_to_utf16(&marked))
    }

    fn unmark_text(&mut self, _: &mut Window, cx: &mut Context<Self>) {
        self.buffer.unmark();
        cx.notify();
    }

    fn replace_text_in_range(
        &mut self,
        range: Option<Range<usize>>,
        text: &str,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let range = range.map(|range| self.buffer.range_from_utf16(&range));
        self.edit(range, text, cx);
    }

    fn replace_and_mark_text_in_range(
        &mut self,
        range: Option<Range<usize>>,
        text: &str,
        selected: Option<Range<usize>>,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let range = range.map(|range| self.buffer.range_from_utf16(&range));
        self.buffer.compose(range, text, selected);
        cx.emit(Changed);
        cx.notify();
    }

    fn bounds_for_range(
        &mut self,
        range: Range<usize>,
        _: Bounds<Pixels>,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<Bounds<Pixels>> {
        let range = self.buffer.range_from_utf16(&range);
        match self.layout.as_ref()? {
            Layout::Line(line, bounds) => {
                let corner = |index, y| point(bounds.left() + line.x_for_index(index), y);
                Some(Bounds::from_corners(
                    corner(range.start, bounds.top()),
                    corner(range.end, bounds.bottom()),
                ))
            }
            Layout::Lines(wrapped, bounds) => {
                let start = bounds.origin + wrapped.position(range.start);
                let end = bounds.origin + wrapped.position(range.end);
                let bottom = point(end.x, end.y + wrapped.line_height());
                Some(Bounds::from_corners(start, bottom))
            }
        }
    }

    fn character_index_for_point(
        &mut self,
        position: Point<Pixels>,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<usize> {
        Some(self.buffer.to_utf16(self.offset_at(position)))
    }
}

impl Render for TextInput {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let multiline = self.rows.is_some();
        div()
            .id("text-input")
            .role(Role::TextInput)
            .aria_label(self.label.clone())
            .aria_placeholder(self.placeholder.clone())
            .aria_value(self.text().to_owned())
            .key_context(if multiline {
                "TextInput multiline"
            } else {
                CONTEXT
            })
            .track_focus(&self.focus)
            .flex_1()
            .min_w_0()
            .overflow_hidden()
            .cursor(CursorStyle::IBeam)
            .on_action(cx.listener(Self::backspace))
            .on_action(cx.listener(Self::delete))
            .on_action(cx.listener(Self::paste))
            .on_action(cx.listener(Self::copy))
            .on_action(cx.listener(Self::cut))
            .on_action(cx.listener(|this, _: &Left, _, cx| this.move_to(this.buffer.left(), cx)))
            .on_action(cx.listener(|this, _: &Right, _, cx| this.move_to(this.buffer.right(), cx)))
            .on_action(cx.listener(|this, _: &Home, _, cx| this.move_to(this.line_start(), cx)))
            .on_action(cx.listener(|this, _: &End, _, cx| this.move_to(this.line_end(), cx)))
            .on_action(cx.listener(|this, _: &SelectLeft, _, cx| {
                this.select_to(this.buffer.previous(), cx);
            }))
            .on_action(cx.listener(|this, _: &SelectRight, _, cx| {
                this.select_to(this.buffer.next(), cx);
            }))
            .on_action(cx.listener(|this, _: &SelectHome, _, cx| {
                this.select_to(this.line_start(), cx);
            }))
            .on_action(cx.listener(|this, _: &SelectEnd, _, cx| {
                this.select_to(this.line_end(), cx);
            }))
            .on_action(cx.listener(|this, _: &SelectAll, _, cx| {
                this.buffer.select(0..this.text().len());
                cx.notify();
            }))
            .on_mouse_down(MouseButton::Left, cx.listener(Self::mouse_down))
            .on_mouse_move(cx.listener(Self::mouse_move))
            .on_mouse_up(
                MouseButton::Left,
                cx.listener(|this, _, _, _| this.mouse_up()),
            )
            .on_mouse_up_out(
                MouseButton::Left,
                cx.listener(|this, _, _, _| this.mouse_up()),
            )
            .when(multiline, |input| {
                input
                    .on_action(cx.listener(|this, _: &Newline, _, cx| this.edit(None, "\n", cx)))
                    .on_action(
                        cx.listener(|this, _: &Up, _, cx| this.move_to(this.row_away(-1.0), cx)),
                    )
                    .on_action(
                        cx.listener(|this, _: &Down, _, cx| this.move_to(this.row_away(1.0), cx)),
                    )
                    .on_action(cx.listener(|this, _: &SelectUp, _, cx| {
                        this.select_to(this.row_away(-1.0), cx);
                    }))
                    .on_action(cx.listener(|this, _: &SelectDown, _, cx| {
                        this.select_to(this.row_away(1.0), cx);
                    }))
                    .on_scroll(cx.listener(Self::scroll_rows))
            })
            .map(|input| {
                let entity = cx.entity();
                if multiline {
                    input.child(LinesElement { input: entity })
                } else {
                    input.child(TextElement { input: entity })
                }
            })
    }
}
