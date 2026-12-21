//! Photo `@`-mentions in the agent composer: detecting an active `@query` at the cursor,
//! filtering the photos in the current folder, drawing the picker popup above the composer, and
//! rendering mention chips in the composer and in sent messages.

use std::path::PathBuf;

use gpui::{
    App, ClickEvent, Context, IntoElement, ScrollHandle, SharedString, Window, div, prelude::*, px,
};
use rohditor_agent::Mention;

use super::AgentPanel;
use crate::assets::Icon;
use crate::theme::{RADIUS, SMALL_FONT_SIZE, theme};
use crate::ui::button::icon;
use crate::ui::test_id::TestId as _;

/// An `@query` currently being typed at the cursor.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct ActiveMention {
    /// Byte offset of the `'@'`.
    pub start: usize,
    /// Byte offset of the cursor.
    pub end: usize,
    /// Text after `'@'` up to the cursor.
    pub query: String,
}

/// Find an `@query` ending at `cursor` (a UTF-8 byte offset). `'@'` must be at the start of the
/// text or preceded by whitespace, and the query may not contain whitespace.
pub(super) fn active_mention(text: &str, cursor: usize) -> Option<ActiveMention> {
    let cursor = cursor.min(text.len());
    let before = text.get(..cursor)?;
    let at = before.rfind('@')?;
    let preceded_by_boundary = before[..at]
        .chars()
        .next_back()
        .is_none_or(char::is_whitespace);
    if !preceded_by_boundary {
        return None;
    }
    let query = &before[at + 1..];
    if query.chars().any(char::is_whitespace) {
        return None;
    }
    Some(ActiveMention {
        start: at,
        end: cursor,
        query: query.to_owned(),
    })
}

/// Filter `photos` by case-insensitive substring match against `query`, preserving display order.
pub(super) fn filter_photos(photos: &[(String, PathBuf)], query: &str) -> Vec<Mention> {
    let needle = query.to_lowercase();
    photos
        .iter()
        .filter(|(name, _)| needle.is_empty() || name.to_lowercase().contains(&needle))
        .map(|(name, path)| Mention {
            name: name.clone(),
            path: path.clone(),
        })
        .collect()
}

/// Text to insert at the cursor when a photo is dropped onto the message box.
pub(super) fn drop_insertion(before_cursor: &str, name: &str) -> String {
    if !before_cursor.is_empty() && !before_cursor.ends_with(char::is_whitespace) {
        format!(" @{name} ")
    } else {
        format!("@{name} ")
    }
}

/// State of the `@`-mention picker popup.
#[derive(Default)]
pub(super) struct MentionPicker {
    pub(super) selected: usize,
    /// The `@` byte offset the user dismissed with Escape, so it stays closed until they move
    /// away or start another mention.
    dismissed_at: Option<usize>,
    last_trigger: Option<(usize, String)>,
    scroll: ScrollHandle,
}

impl MentionPicker {
    pub(super) fn sync(&mut self, active: Option<&ActiveMention>) {
        let Some(active) = active else {
            self.dismissed_at = None;
            self.last_trigger = None;
            self.selected = 0;
            return;
        };
        if self.dismissed_at.is_some_and(|at| at != active.start) {
            self.dismissed_at = None;
        }
        let trigger = (active.start, active.query.clone());
        if self.last_trigger.as_ref() != Some(&trigger) {
            self.last_trigger = Some(trigger);
            self.selected = 0;
        }
    }

    pub(super) fn is_dismissed(&self, active: &ActiveMention) -> bool {
        self.dismissed_at == Some(active.start)
    }

    pub(super) fn dismiss(&mut self, start: usize) {
        self.dismissed_at = Some(start);
    }

    pub(super) fn reset(&mut self) {
        self.dismissed_at = None;
        self.last_trigger = None;
        self.selected = 0;
    }

    pub(super) fn step(&mut self, delta: isize, count: usize) {
        if count == 0 {
            self.selected = 0;
            return;
        }
        let current = self.selected.min(count - 1) as isize;
        self.selected = (current + delta).rem_euclid(count as isize) as usize;
        self.scroll.scroll_to_item(self.selected);
    }
}

/// A removable photo chip inside the composer.
pub(super) fn composer_mention_chip(
    name: &str,
    on_remove: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> impl IntoElement {
    let theme = theme();
    let label = SharedString::from(name.to_owned());
    let remove_id = SharedString::from(format!("remove-mention:{name}"));
    div()
        .test_id(format!("mention-chip:{name}"))
        .flex()
        .items_center()
        .gap_1()
        .max_w_full()
        .pl_1p5()
        .pr_1()
        .py(px(2.0))
        .rounded(RADIUS)
        .border_1()
        .border_color(theme.border)
        .bg(theme.element)
        .text_size(SMALL_FONT_SIZE)
        .text_color(theme.text)
        .child(icon(Icon::Image, theme.accent))
        .child(div().min_w_0().truncate().child(label))
        .child(
            div()
                .id(remove_id.clone())
                .test_id(remove_id)
                .flex()
                .items_center()
                .justify_center()
                .rounded(RADIUS)
                .cursor_pointer()
                .text_color(theme.muted)
                .hover(move |style| style.text_color(theme.text).bg(theme.hover))
                .child(icon(Icon::Close, theme.muted))
                .on_click(on_remove),
        )
}

/// A compact photo chip shown inside a sent user message or thread link row.
pub(super) fn message_mention_chip(name: &str) -> impl IntoElement {
    let theme = theme();
    let label = SharedString::from(name.to_owned());
    div()
        .flex()
        .items_center()
        .gap_1()
        .max_w_full()
        .px_1p5()
        .py(px(1.0))
        .rounded(RADIUS)
        .border_1()
        .border_color(theme.border)
        .bg(theme.panel)
        .text_size(SMALL_FONT_SIZE)
        .text_color(theme.accent)
        .child(icon(Icon::Image, theme.accent))
        .child(div().min_w_0().truncate().child(label))
}

impl AgentPanel {
    /// The active, non-dismissed `@query` in the message box, if any.
    pub(super) fn open_mention(&self, cx: &App) -> Option<ActiveMention> {
        let input = self.composer.read(cx);
        let active = active_mention(input.text(), input.cursor())?;
        (!self.mention_picker.is_dismissed(&active)).then_some(active)
    }

    /// Photos matching the active `@query`, if the picker is open.
    pub(super) fn mention_matches(&self, cx: &App) -> Option<(ActiveMention, Vec<Mention>)> {
        let active = self.open_mention(cx)?;
        let photos = self.library.read(cx).mentionable_photos();
        let matches = filter_photos(&photos, &active.query);
        Some((active, matches))
    }

    pub(super) fn sync_mention_picker(&mut self, cx: &App) {
        let input = self.composer.read(cx);
        let active = active_mention(input.text(), input.cursor());
        self.mention_picker.sync(active.as_ref());
    }

    /// The popup list of matching photos shown directly above the message box while typing `@`.
    pub(super) fn mention_picker_view(
        &self,
        cx: &mut Context<Self>,
    ) -> Option<impl IntoElement + use<>> {
        let (_, matches) = self.mention_matches(cx)?;
        let theme = theme();
        let selected = self
            .mention_picker
            .selected
            .min(matches.len().saturating_sub(1));
        let empty_text = if self.library.read(cx).len() == 0 {
            "No photos in this folder"
        } else {
            "No matching photos"
        };
        let rows: Vec<_> = matches
            .into_iter()
            .enumerate()
            .map(|(index, mention)| {
                let active = index == selected;
                let name = SharedString::from(mention.name.clone());
                let row_id = SharedString::from(format!("mention-option:{index}"));
                let test_id = format!("mention-option:{}", mention.name);
                div()
                    .id(row_id)
                    .test_id(test_id)
                    .flex()
                    .items_center()
                    .gap_1p5()
                    .px_2()
                    .py_1()
                    .rounded(RADIUS)
                    .cursor_pointer()
                    .when(active, |row| row.bg(theme.selected))
                    .when(!active, |row| row.hover(move |style| style.bg(theme.hover)))
                    .child(icon(Icon::Image, theme.accent))
                    .child(div().flex_1().min_w_0().truncate().child(name))
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.pick_mention(mention.clone(), window, cx);
                    }))
            })
            .collect();
        Some(
            div()
                .id("mention-picker")
                .test_id("mention-picker")
                .flex()
                .flex_col()
                .flex_none()
                .mx_2()
                .p_1()
                .gap(px(1.0))
                .max_h(px(200.0))
                .overflow_y_scroll()
                .track_scroll(&self.mention_picker.scroll)
                .rounded(RADIUS)
                .border_1()
                .border_color(theme.border)
                .bg(theme.elevated)
                .shadow_md()
                .text_size(SMALL_FONT_SIZE)
                .when(rows.is_empty(), |picker| {
                    picker.child(
                        div()
                            .px_2()
                            .py_1()
                            .text_color(theme.faint)
                            .child(empty_text),
                    )
                })
                .children(rows),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn detects_at_mentions_at_word_boundaries() {
        assert_eq!(
            active_mention("@", 1),
            Some(ActiveMention {
                start: 0,
                end: 1,
                query: String::new(),
            })
        );
        assert_eq!(
            active_mention("Edit @sun", 9),
            Some(ActiveMention {
                start: 5,
                end: 9,
                query: "sun".into(),
            })
        );
        assert_eq!(
            active_mention("Edit\n@a.arw", 11),
            Some(ActiveMention {
                start: 5,
                end: 11,
                query: "a.arw".into(),
            })
        );
        // Email address or whitespace after `@` does not trigger.
        assert_eq!(active_mention("user@example.com", 16), None);
        assert_eq!(active_mention("Edit @A.ARW like", 16), None);
        // Cursor moved before `@`.
        assert_eq!(active_mention("Edit @sun", 3), None);
    }

    #[test]
    fn filters_photos_case_insensitively() {
        let photos = vec![
            ("A.ARW".into(), PathBuf::from("/p/A.ARW")),
            ("B.ARW".into(), PathBuf::from("/p/B.ARW")),
            ("Sunset.ARW".into(), PathBuf::from("/p/Sunset.ARW")),
        ];
        assert_eq!(filter_photos(&photos, "").len(), 3);
        let filtered = filter_photos(&photos, "sun");
        assert_eq!(filtered.len(), 1);
        assert_eq!(filtered[0].name, "Sunset.ARW");
    }

    #[test]
    fn drop_insertion_adds_leading_space_only_when_needed() {
        assert_eq!(drop_insertion("", "A.ARW"), "@A.ARW ");
        assert_eq!(drop_insertion("Edit ", "A.ARW"), "@A.ARW ");
        assert_eq!(drop_insertion("Edit", "A.ARW"), " @A.ARW ");
    }
}
