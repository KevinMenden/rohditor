//! Read-only selectable, copyable text spanning one or more wrapped blocks.
//!
//! A single [`TextSelection`] entity tracks the active selection across every
//! [`selectable_text`] block registered inside a scrollable container (such as the agent panel's
//! thread). Dragging inside or between blocks selects text across them, double-clicking selects
//! a word, triple-clicking selects a block, clicking a link without dragging opens it, and
//! Ctrl/Cmd+C copies the selected text to the clipboard.

use std::ops::Range;

use gpui::{
    AnyElement, App, AvailableSpace, Bounds, ClipboardItem, Context, CursorStyle, Element,
    ElementId, Entity, FocusHandle, Focusable, GlobalElementId, HighlightStyle, InspectorElementId,
    IntoElement, LayoutId, MouseDownEvent, MouseMoveEvent, MouseUpEvent, Pixels, Point,
    SharedString, Style, TextRun, Window, fill, px, relative, size,
};

use super::text_input::Wrapped;
use crate::theme::theme;

/// Key-binding context active while a [`TextSelection`] holds keyboard focus.
pub const CONTEXT: &str = "SelectableText";

/// One endpoint of a selection: a registered block id and a UTF-8 byte offset within it.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Anchor {
    block: SharedString,
    offset: usize,
}

/// Geometry and text of one selectable block painted in the current frame.
struct PaintedBlock {
    id: SharedString,
    text: SharedString,
    bounds: Bounds<Pixels>,
    wrapped: Option<Wrapped>,
    links: Vec<(Range<usize>, String)>,
}

/// Shared selection state for a group of [`selectable_text`] blocks.
pub struct TextSelection {
    focus: FocusHandle,
    anchor: Option<Anchor>,
    cursor: Option<Anchor>,
    dragging: bool,
    drag_moved: bool,
    pending_link: Option<String>,
    blocks: Vec<PaintedBlock>,
}

impl Focusable for TextSelection {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

impl TextSelection {
    pub fn new(cx: &mut Context<Self>) -> Self {
        Self {
            focus: cx.focus_handle(),
            anchor: None,
            cursor: None,
            dragging: false,
            drag_moved: false,
            pending_link: None,
            blocks: Vec::new(),
        }
    }

    /// Forget the previous frame's block layout before rebuilding the view.
    pub fn begin_frame(&mut self) {
        self.blocks.clear();
    }

    /// Clear the active selection.
    pub fn clear(&mut self, cx: &mut Context<Self>) {
        if self.anchor.is_some() || self.cursor.is_some() {
            self.anchor = None;
            self.cursor = None;
            self.dragging = false;
            self.drag_moved = false;
            self.pending_link = None;
            cx.notify();
        }
    }

    /// Copy the currently selected text across all registered blocks to the clipboard.
    pub fn copy(&mut self, cx: &mut Context<Self>) {
        let text = self.selected_text();
        if !text.is_empty() {
            cx.write_to_clipboard(ClipboardItem::new_string(text));
        }
    }

    /// Select all text across all registered blocks.
    pub fn select_all(&mut self, cx: &mut Context<Self>) {
        let (Some(first), Some(last)) = (self.blocks.first(), self.blocks.last()) else {
            return;
        };
        self.anchor = Some(Anchor {
            block: first.id.clone(),
            offset: 0,
        });
        self.cursor = Some(Anchor {
            block: last.id.clone(),
            offset: last.text.len(),
        });
        cx.notify();
    }

    /// Whether a non-empty selection is currently active.
    pub fn has_selection(&self) -> bool {
        self.ordered_range().is_some()
    }

    /// The selected text, joining separate blocks with newlines.
    pub fn selected_text(&self) -> String {
        let Some((start_idx, start_off, end_idx, end_off)) = self.ordered_range() else {
            return String::new();
        };
        let mut parts = Vec::with_capacity(end_idx - start_idx + 1);
        for (index, block) in self.blocks[start_idx..=end_idx].iter().enumerate() {
            let abs = start_idx + index;
            let from = if abs == start_idx { start_off } else { 0 };
            let to = if abs == end_idx {
                end_off
            } else {
                block.text.len()
            };
            let from = clamp_char_boundary(&block.text, from);
            let to = clamp_char_boundary(&block.text, to);
            if from < to {
                parts.push(&block.text[from..to]);
            }
        }
        parts.join("\n")
    }

    /// Handle a left mouse press inside the container hosting the selectable blocks.
    pub fn mouse_down(
        &mut self,
        event: &MouseDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some((index, offset)) = self.hit_test(event.position, false) else {
            // Clicking empty space outside any block clears the selection.
            if self.anchor.is_some() || self.cursor.is_some() {
                self.anchor = None;
                self.cursor = None;
                cx.notify();
            }
            return;
        };
        let block = &self.blocks[index];
        let id = block.id.clone();
        let link = block
            .links
            .iter()
            .find(|(range, _)| range.contains(&offset))
            .map(|(_, url)| url.clone());
        window.focus(&self.focus, cx);
        cx.stop_propagation();
        if event.click_count >= 3 {
            self.anchor = Some(Anchor {
                block: id.clone(),
                offset: 0,
            });
            self.cursor = Some(Anchor {
                block: id,
                offset: block.text.len(),
            });
            self.dragging = false;
            self.pending_link = None;
        } else if event.click_count == 2 {
            let range = word_range(&block.text, offset);
            self.anchor = Some(Anchor {
                block: id.clone(),
                offset: range.start,
            });
            self.cursor = Some(Anchor {
                block: id,
                offset: range.end,
            });
            self.dragging = false;
            self.pending_link = None;
        } else if event.modifiers.shift && self.anchor.is_some() {
            self.cursor = Some(Anchor { block: id, offset });
            self.dragging = true;
            self.drag_moved = true;
            self.pending_link = None;
        } else {
            self.anchor = Some(Anchor {
                block: id.clone(),
                offset,
            });
            self.cursor = Some(Anchor { block: id, offset });
            self.dragging = true;
            self.drag_moved = false;
            self.pending_link = link;
        }
        cx.notify();
    }

    /// Extend the selection while dragging with the left button held.
    pub fn mouse_move(&mut self, event: &MouseMoveEvent, cx: &mut Context<Self>) {
        if !self.dragging {
            return;
        }
        if !event.dragging() {
            self.dragging = false;
            return;
        }
        let Some((index, offset)) = self.hit_test(event.position, true) else {
            return;
        };
        let next = Anchor {
            block: self.blocks[index].id.clone(),
            offset,
        };
        if self.cursor.as_ref() != Some(&next) {
            self.drag_moved = true;
            self.cursor = Some(next);
            cx.notify();
        }
    }

    /// Finish a press or drag; open the clicked link if the pointer did not drag.
    pub fn mouse_up(&mut self, _event: &MouseUpEvent, cx: &mut Context<Self>) {
        let open = if self.dragging && !self.drag_moved {
            self.pending_link.take()
        } else {
            self.pending_link = None;
            None
        };
        self.dragging = false;
        self.drag_moved = false;
        if let Some(url) = open {
            cx.open_url(&url);
        }
    }

    fn register_bounds(
        &mut self,
        id: SharedString,
        text: SharedString,
        bounds: Bounds<Pixels>,
        links: Vec<(Range<usize>, String)>,
    ) {
        if let Some(existing) = self.blocks.iter_mut().find(|entry| entry.id == id) {
            existing.text = text;
            existing.bounds = bounds;
            existing.links = links;
        } else {
            self.blocks.push(PaintedBlock {
                id,
                text,
                bounds,
                wrapped: None,
                links,
            });
        }
    }

    fn attach_layout(&mut self, id: &SharedString, wrapped: Wrapped) {
        if let Some(existing) = self.blocks.iter_mut().find(|entry| &entry.id == id) {
            existing.wrapped = Some(wrapped);
        }
    }

    /// Ordered `(start_block, start_offset, end_block, end_offset)` when the selection is
    /// non-empty and both endpoints are currently registered.
    fn ordered_range(&self) -> Option<(usize, usize, usize, usize)> {
        let (anchor, cursor) = (self.anchor.as_ref()?, self.cursor.as_ref()?);
        let anchor_idx = self.blocks.iter().position(|b| b.id == anchor.block)?;
        let cursor_idx = self.blocks.iter().position(|b| b.id == cursor.block)?;
        let a = (
            anchor_idx,
            anchor.offset.min(self.blocks[anchor_idx].text.len()),
        );
        let b = (
            cursor_idx,
            cursor.offset.min(self.blocks[cursor_idx].text.len()),
        );
        let (start, end) = if a <= b { (a, b) } else { (b, a) };
        if start == end {
            None
        } else {
            Some((start.0, start.1, end.0, end.1))
        }
    }

    /// Selection byte range inside block `id`, if the active selection touches it.
    fn range_for_block(&self, id: &SharedString) -> Option<Range<usize>> {
        let (start_idx, start_off, end_idx, end_off) = self.ordered_range()?;
        let index = self.blocks.iter().position(|b| &b.id == id)?;
        if index < start_idx || index > end_idx {
            return None;
        }
        let from = if index == start_idx { start_off } else { 0 };
        let to = if index == end_idx {
            end_off
        } else {
            self.blocks[index].text.len()
        };
        (from < to).then_some(from..to)
    }

    /// Find the block and byte offset at `position`. When `allow_nearest` is true (dragging),
    /// positions in gaps between blocks or outside the top/bottom snap to the nearest block.
    fn hit_test(&self, position: Point<Pixels>, allow_nearest: bool) -> Option<(usize, usize)> {
        if let Some((index, block)) = self
            .blocks
            .iter()
            .enumerate()
            .find(|(_, block)| block.bounds.contains(&position))
        {
            let offset = block
                .wrapped
                .as_ref()
                .map_or(0, |w| w.offset_at(position - block.bounds.origin));
            return Some((index, clamp_char_boundary(&block.text, offset)));
        }
        if !allow_nearest || self.blocks.is_empty() {
            return None;
        }
        let (index, block) = self.blocks.iter().enumerate().min_by(|(_, a), (_, b)| {
            let da = vertical_distance(position.y, a.bounds);
            let db = vertical_distance(position.y, b.bounds);
            da.partial_cmp(&db).unwrap_or(std::cmp::Ordering::Equal)
        })?;
        let offset = if position.y < block.bounds.top() {
            0
        } else if position.y > block.bounds.bottom() {
            block.text.len()
        } else {
            block
                .wrapped
                .as_ref()
                .map_or(0, |w| w.offset_at(position - block.bounds.origin))
        };
        Some((index, clamp_char_boundary(&block.text, offset)))
    }
}

fn vertical_distance(y: Pixels, bounds: Bounds<Pixels>) -> f32 {
    if y < bounds.top() {
        f32::from(bounds.top() - y)
    } else if y > bounds.bottom() {
        f32::from(y - bounds.bottom())
    } else {
        0.0
    }
}

/// A highlight range with an optional font family override, for inline code and similar.
#[derive(Clone, Debug)]
pub struct TextHighlight {
    pub style: HighlightStyle,
    pub font_family: Option<SharedString>,
}

impl From<HighlightStyle> for TextHighlight {
    fn from(style: HighlightStyle) -> Self {
        Self {
            style,
            font_family: None,
        }
    }
}

/// Build a selectable, wrapped text element that inherits font and color from its parent.
pub fn selectable_text(
    selection: Entity<TextSelection>,
    id: impl Into<SharedString>,
    text: impl Into<SharedString>,
) -> AnyElement {
    selectable_styled(selection, id, text, Vec::new(), Vec::new())
}

/// Build a selectable, wrapped text element with inline highlights and clickable links.
pub fn selectable_styled(
    selection: Entity<TextSelection>,
    id: impl Into<SharedString>,
    text: impl Into<SharedString>,
    highlights: Vec<(Range<usize>, TextHighlight)>,
    links: Vec<(Range<usize>, String)>,
) -> AnyElement {
    SelectableElement {
        selection,
        id: id.into(),
        text: text.into(),
        highlights,
        links,
    }
    .into_any_element()
}

struct SelectableElement {
    selection: Entity<TextSelection>,
    id: SharedString,
    text: SharedString,
    highlights: Vec<(Range<usize>, TextHighlight)>,
    links: Vec<(Range<usize>, String)>,
}

struct Prepared {
    wrapped: Wrapped,
}

impl SelectableElement {
    fn runs(&self, window: &Window) -> (Pixels, Vec<TextRun>, Pixels) {
        let style = window.text_style();
        let font_size = style.font_size.to_pixels(window.rem_size());
        let line_height = style.line_height_in_pixels(window.rem_size());
        let base = TextRun {
            len: self.text.len(),
            font: style.font(),
            color: style.color,
            background_color: None,
            underline: None,
            strikethrough: None,
        };
        let runs = build_runs(self.text.len(), base, &self.highlights);
        (font_size, runs, line_height)
    }
}

impl Element for SelectableElement {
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
        _: &mut App,
    ) -> (LayoutId, ()) {
        let text = self.text.clone();
        let (font_size, runs, line_height) = self.runs(window);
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
            if text.is_empty() {
                return size(width, px(0.0));
            }
            let wrap = width.max(px(1.0));
            let shaped = Wrapped::shape(
                &text,
                &runs,
                font_size,
                wrap,
                line_height,
                window.text_system(),
            );
            size(width, shaped.height())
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
        let (font_size, runs, line_height) = self.runs(window);
        let wrap = bounds.size.width.max(px(1.0));
        let wrapped = Wrapped::shape(
            &self.text,
            &runs,
            font_size,
            wrap,
            line_height,
            window.text_system(),
        );
        // Register bounds during prepaint so every block is known by the time paint runs on any
        // block (even on the very first frame after `begin_frame`).
        self.selection.update(cx, |state, _| {
            state.register_bounds(
                self.id.clone(),
                self.text.clone(),
                bounds,
                self.links.clone(),
            );
        });
        Prepared { wrapped }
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
        let theme = theme();
        let focused = self.selection.read(cx).focus.is_focused(window);
        let link_hovered = !self.links.is_empty() && {
            let pos = window.mouse_position();
            bounds.contains(&pos) && {
                let offset = prepared.wrapped.offset_at(pos - bounds.origin);
                self.links.iter().any(|(range, _)| range.contains(&offset))
            }
        };
        let hitbox = window.insert_hitbox(bounds, gpui::HitboxBehavior::Normal);
        window.set_cursor_style(
            if link_hovered {
                CursorStyle::PointingHand
            } else {
                CursorStyle::IBeam
            },
            &hitbox,
        );
        if focused || self.selection.read(cx).dragging {
            let range = self.selection.read(cx).range_for_block(&self.id);
            if let Some(range) = range {
                for rect in prepared.wrapped.selection(&range) {
                    window.paint_quad(fill(
                        Bounds::new(rect.origin + bounds.origin, rect.size),
                        theme.fill,
                    ));
                }
            }
        }
        prepared.wrapped.paint(bounds.origin, window, cx);
        let wrapped = std::mem::take(&mut prepared.wrapped);
        self.selection.update(cx, |state, _| {
            state.attach_layout(&self.id, wrapped);
        });
    }
}

/// Split `0..len` into non-overlapping [`TextRun`]s applying every highlight in order.
fn build_runs(
    len: usize,
    base: TextRun,
    highlights: &[(Range<usize>, TextHighlight)],
) -> Vec<TextRun> {
    if len == 0 {
        return Vec::new();
    }
    if highlights.is_empty() {
        return vec![base];
    }
    let mut edges = Vec::with_capacity(highlights.len() * 2 + 2);
    edges.push(0);
    edges.push(len);
    for (range, _) in highlights {
        edges.push(range.start.min(len));
        edges.push(range.end.min(len));
    }
    edges.sort_unstable();
    edges.dedup();
    let mut runs = Vec::with_capacity(edges.len());
    for pair in edges.windows(2) {
        let (start, end) = (pair[0], pair[1]);
        if start >= end {
            continue;
        }
        let mut run = base.clone();
        run.len = end - start;
        for (range, highlight) in highlights {
            if range.start <= start && end <= range.end {
                let style = &highlight.style;
                if let Some(weight) = style.font_weight {
                    run.font.weight = weight;
                }
                if let Some(font_style) = style.font_style {
                    run.font.style = font_style;
                }
                if let Some(family) = &highlight.font_family {
                    run.font.family = family.clone();
                }
                if let Some(color) = style.color {
                    run.color = color;
                }
                if let Some(background) = style.background_color {
                    run.background_color = Some(background);
                }
                if let Some(underline) = style.underline {
                    run.underline = Some(underline);
                }
                if let Some(strikethrough) = style.strikethrough {
                    run.strikethrough = Some(strikethrough);
                }
            }
        }
        runs.push(run);
    }
    runs
}

/// Expand `offset` to the surrounding word (`alphanumeric` or `_`).
fn word_range(text: &str, offset: usize) -> Range<usize> {
    let offset = clamp_char_boundary(text, offset);
    let is_word = |ch: char| ch.is_alphanumeric() || ch == '_';
    let start = text[..offset]
        .char_indices()
        .rev()
        .take_while(|(_, ch)| is_word(*ch))
        .last()
        .map_or(offset, |(index, _)| index);
    let end = text[offset..]
        .char_indices()
        .take_while(|(_, ch)| is_word(*ch))
        .last()
        .map_or(offset, |(index, ch)| offset + index + ch.len_utf8());
    start..end
}

fn clamp_char_boundary(text: &str, mut offset: usize) -> usize {
    offset = offset.min(text.len());
    while !text.is_char_boundary(offset) {
        offset -= 1;
    }
    offset
}

#[cfg(test)]
mod tests {
    use gpui::{FontWeight, font, rgb};

    use super::*;

    fn base(len: usize) -> TextRun {
        TextRun {
            len,
            font: font("Noto Sans"),
            color: rgb(0xffffff).into(),
            background_color: None,
            underline: None,
            strikethrough: None,
        }
    }

    #[test]
    fn build_runs_handles_overlapping_styles() {
        let highlights = vec![
            (
                2..8,
                TextHighlight::from(HighlightStyle {
                    font_weight: Some(FontWeight::BOLD),
                    ..Default::default()
                }),
            ),
            (
                5..10,
                TextHighlight::from(HighlightStyle {
                    color: Some(rgb(0xff0000).into()),
                    ..Default::default()
                }),
            ),
        ];
        let runs = build_runs(12, base(12), &highlights);
        assert_eq!(
            runs.iter().map(|r| r.len).collect::<Vec<_>>(),
            [2, 3, 3, 2, 2]
        );
        assert_eq!(runs[0].font.weight, FontWeight::NORMAL);
        assert_eq!(runs[1].font.weight, FontWeight::BOLD);
        assert_eq!(runs[2].font.weight, FontWeight::BOLD);
        assert_eq!(runs[2].color, rgb(0xff0000).into());
        assert_eq!(runs[3].font.weight, FontWeight::NORMAL);
        assert_eq!(runs[3].color, rgb(0xff0000).into());
        assert_eq!(runs[4].font.weight, FontWeight::NORMAL);
    }

    #[test]
    fn build_runs_applies_font_family_only_to_its_range() {
        let highlights = vec![(
            2..5,
            TextHighlight {
                style: HighlightStyle::default(),
                font_family: Some("DejaVu Sans Mono".into()),
            },
        )];
        let runs = build_runs(8, base(8), &highlights);
        assert_eq!(
            runs.iter().map(|run| run.len).collect::<Vec<_>>(),
            [2, 3, 3]
        );
        assert_eq!(runs[0].font.family, "Noto Sans");
        assert_eq!(runs[1].font.family, "DejaVu Sans Mono");
        assert_eq!(runs[2].font.family, "Noto Sans");
    }

    #[test]
    fn word_range_selects_identifier_around_offset() {
        let text = "set light_exposure  to 1.5";
        assert_eq!(word_range(text, 7), 4..18);
        assert_eq!(word_range(text, 3), 0..3);
        assert_eq!(word_range(text, 19), 19..19);
        assert_eq!(word_range(text, text.len()), 25..26);
    }
}
