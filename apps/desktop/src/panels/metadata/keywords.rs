//! The text of the keywords field, and completing a keyword from those already used.

use std::ops::Range;

use gpui::{
    Context, Focusable as _, IntoElement, MouseButton, SharedString, Window, div, prelude::*,
};
use rohditor_sidecar::photo_metadata::has_keyword;

use super::{LABEL_GAP, LABEL_WIDTH, MetadataPanel};
use crate::theme::{RADIUS, theme};
use crate::ui::matching;
use crate::ui::test_id::TestId as _;

const MAX_SUGGESTIONS: usize = 6;
/// A pasted list may have one keyword per line.
const SEPARATORS: [char; 2] = [',', '\n'];

pub(super) fn parse(text: &str) -> Vec<String> {
    let keywords = text.split(SEPARATORS).map(str::trim);
    keywords
        .filter(|keyword| !keyword.is_empty())
        .map(str::to_owned)
        .collect()
}

pub(super) fn format(keywords: &[String]) -> String {
    keywords.join(", ")
}

/// Where the keyword around `cursor` is in `text`, without the space around it.
fn keyword_at(text: &str, cursor: usize) -> Range<usize> {
    let start = text[..cursor].rfind(SEPARATORS).map_or(0, |at| at + 1);
    let end = text[cursor..]
        .find(SEPARATORS)
        .map_or(text.len(), |at| cursor + at);
    let keyword = &text[start..end];
    let start = end - keyword.trim_start().len();
    start..start + keyword.trim().len()
}

/// The keywords of `known` that the one being typed at `cursor` may become, those that start
/// with it first. None before anything of it is typed.
fn suggestions(text: &str, cursor: usize, known: &[String]) -> Vec<String> {
    let typed = text.get(keyword_at(text, cursor).start..cursor);
    let typed = typed.unwrap_or_default().to_lowercase();
    if typed.trim().is_empty() {
        return Vec::new();
    }
    let used = parse(text);
    let (first, rest): (Vec<_>, Vec<_>) = known
        .iter()
        .filter(|keyword| matching::words(keyword, &typed) && !has_keyword(&used, keyword))
        .partition(|keyword| keyword.to_lowercase().starts_with(&typed));
    let found = first.into_iter().chain(rest);
    found.take(MAX_SUGGESTIONS).cloned().collect()
}

/// The list below the keywords field.
#[derive(Default)]
pub(super) struct Completion {
    /// Something was typed since the list was last closed.
    pub open: bool,
    /// The row the arrow keys chose; Enter keeps what is typed while there is none.
    chosen: Option<usize>,
}

impl Completion {
    pub fn typed(&mut self, open: bool) {
        *self = Self { open, chosen: None };
    }

    fn step(&mut self, forward: bool, count: usize) {
        self.chosen = match (self.chosen, forward) {
            (None, true) => Some(0),
            (None, false) => Some(count - 1),
            (Some(row), true) => (row + 1 < count).then_some(row + 1),
            (Some(row), false) => row.checked_sub(1),
        };
    }
}

impl MetadataPanel {
    /// What the open list offers; empty while it is closed.
    fn suggested(&self, window: &Window, cx: &Context<Self>) -> Vec<String> {
        let input = self.fields.keywords.input.read(cx);
        if !self.completion.open || !input.focus_handle(cx).is_focused(window) {
            return Vec::new();
        }
        let known = &self.library.read(cx).index_state().facets.keywords;
        suggestions(input.text(), input.cursor(), known)
    }

    /// Move in the list, if it is open.
    pub(super) fn step_suggestion(
        &mut self,
        forward: bool,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let count = self.suggested(window, cx).len();
        if count > 0 {
            self.completion.step(forward, count);
            cx.notify();
        }
        count > 0
    }

    /// Take the chosen keyword of the list, if there is one.
    pub(super) fn accept_suggestion(&mut self, window: &Window, cx: &mut Context<Self>) -> bool {
        let suggested = self.suggested(window, cx);
        let chosen = self.completion.chosen.and_then(|row| suggested.get(row));
        if let Some(keyword) = chosen {
            self.complete(keyword, cx);
        }
        chosen.is_some()
    }

    /// Close the list, if it is open.
    pub(super) fn close_suggestions(&mut self, window: &Window, cx: &mut Context<Self>) -> bool {
        let open = !self.suggested(window, cx).is_empty();
        self.completion.typed(false);
        cx.notify();
        open
    }

    fn complete(&mut self, keyword: &str, cx: &mut Context<Self>) {
        self.fields.keywords.input.update(cx, |input, cx| {
            let range = keyword_at(input.text(), input.cursor());
            let last = input.text()[range.end..].trim().is_empty();
            // Ready for the next one.
            let (range, text) = if last {
                (range.start..input.text().len(), format!("{keyword}, "))
            } else {
                (range, keyword.to_owned())
            };
            input.replace_range(range, &text, cx);
        });
    }

    pub(super) fn suggestion_list(
        &self,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> Option<impl IntoElement + use<>> {
        let suggested = self.suggested(window, cx);
        if suggested.is_empty() {
            return None;
        }
        let theme = theme();
        let rows = suggested.into_iter().enumerate().map(|(row, keyword)| {
            let chosen = self.completion.chosen == Some(row);
            div()
                .id(row)
                .test_id(format!("keyword-suggestion:{keyword}"))
                .px_1p5()
                .rounded(RADIUS)
                .cursor_pointer()
                .truncate()
                .when(chosen, |row| row.bg(theme.selected))
                .when(!chosen, |row| row.hover(move |style| style.bg(theme.hover)))
                // The field keeps the focus, since losing it saves what is typed.
                .on_mouse_down(MouseButton::Left, |_, window, _| window.prevent_default())
                .child(SharedString::from(keyword.clone()))
                .on_click(cx.listener(move |this, _, _, cx| this.complete(&keyword, cx)))
        });
        Some(
            div()
                .id("keyword-suggestions")
                .test_id("keyword-suggestions")
                .flex()
                .flex_col()
                .ml(LABEL_WIDTH + LABEL_GAP)
                .p_1()
                .rounded(RADIUS)
                .border_1()
                .border_color(theme.border)
                .bg(theme.elevated)
                .children(rows.collect::<Vec<_>>()),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn names(keywords: &[&str]) -> Vec<String> {
        keywords.iter().map(|&keyword| keyword.to_owned()).collect()
    }

    #[test]
    fn keywords_are_separated_by_commas_and_lines() {
        let keywords = names(&["blue hour", "Zürich"]);
        assert_eq!(parse(" blue hour,, Zürich\n"), keywords);
        assert_eq!(parse(&format(&keywords)), keywords);
        assert!(parse(" , ").is_empty());
    }

    #[test]
    fn the_keyword_around_the_cursor_is_found() {
        let text = "sea,  blue hour , Zürich";
        let at = |cursor| &text[keyword_at(text, cursor)];
        assert_eq!(at(0), "sea");
        assert_eq!(at(3), "sea");
        assert_eq!(at(10), "blue hour");
        assert_eq!(at(text.len()), "Zürich");
        assert_eq!(keyword_at("sea, ", 5), 5..5);
        assert_eq!(keyword_at("sea,   ", 4), 7..7);
    }

    #[test]
    fn suggestions_match_what_is_typed_up_to_the_cursor() {
        let known = names(&["heron", "North Sea", "sea", "Seagull", "Zürich"]);
        let suggest = |text: &str| suggestions(text, text.len(), &known);
        assert_eq!(suggest("SE"), names(&["sea", "Seagull", "North Sea"]));
        assert_eq!(suggest("sea, se"), names(&["Seagull", "North Sea"]));
        assert_eq!(suggest("zü"), names(&["Zürich"]));
        assert!(suggest("").is_empty() && suggest("sea, ").is_empty());
        // In the middle of the text, and before the space that starts a keyword.
        assert_eq!(suggestions("he, x", 2, &known), names(&["heron"]));
        assert!(suggestions("x,  he", 2, &known).is_empty());
    }
}
