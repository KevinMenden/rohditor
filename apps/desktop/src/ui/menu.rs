//! A list of things to do, shown by [`super::overlays`] as a dropdown or context menu.

use std::rc::Rc;

use gpui::{
    Action, AnyElement, App, Context, DismissEvent, EventEmitter, FocusHandle, Focusable,
    IntoElement, Pixels, Render, Role, ScrollHandle, SharedString, Window, div, prelude::*, px,
};

use crate::actions::Command;
use crate::theme::{RADIUS, SMALL_FONT_SIZE, theme};
use crate::ui::keys::{Confirm, SelectNext, SelectPrevious};
use crate::ui::test_id::TestId as _;

pub const CONTEXT: &str = "Menu";

/// Longer menus scroll.
const MAX_HEIGHT: Pixels = px(440.0);

type Run = Rc<dyn Fn(&mut Window, &mut App)>;

pub struct MenuEntry {
    label: SharedString,
    key: Option<SharedString>,
    /// The current choice of a dropdown.
    checked: bool,
    /// `None` for a heading, which cannot be chosen.
    run: Option<Run>,
}

impl MenuEntry {
    pub fn new(
        label: impl Into<SharedString>,
        run: impl Fn(&mut Window, &mut App) + 'static,
    ) -> Self {
        Self {
            label: label.into(),
            key: None,
            checked: false,
            run: Some(Rc::new(run)),
        }
    }

    /// The name of the group of entries below it.
    pub fn heading(label: impl Into<SharedString>) -> Self {
        Self {
            label: label.into(),
            key: None,
            checked: false,
            run: None,
        }
    }

    /// Runs a command, by its name and with its key.
    pub fn command(action: impl Action) -> Self {
        let command = Command::of(&action);
        let entry = Self::new(command.title(), move |window, cx| {
            window.dispatch_action(action.boxed_clone(), cx);
        });
        entry.key(command.key_label().map(Into::into))
    }

    /// With a shorter name than the command's, where the rest of the menu says what it is about.
    pub fn labelled(mut self, label: impl Into<SharedString>) -> Self {
        self.label = label.into();
        self
    }

    pub fn key(mut self, key: Option<SharedString>) -> Self {
        self.key = key;
        self
    }

    pub fn checked(mut self, checked: bool) -> Self {
        self.checked = checked;
        self
    }
}

pub struct Menu {
    focus: FocusHandle,
    entries: Vec<MenuEntry>,
    selected: Option<usize>,
    scroll: ScrollHandle,
}

impl EventEmitter<DismissEvent> for Menu {}

impl Focusable for Menu {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

impl Menu {
    pub fn new(entries: Vec<MenuEntry>, cx: &mut Context<Self>) -> Self {
        let selected = entries.iter().position(|entry| entry.checked);
        let scroll = ScrollHandle::new();
        if let Some(index) = selected {
            scroll.scroll_to_item(index);
        }
        Self {
            focus: cx.focus_handle(),
            entries,
            selected,
            scroll,
        }
    }

    fn select(&mut self, index: usize, cx: &mut Context<Self>) {
        self.selected = Some(index);
        cx.notify();
    }

    fn select_next(&mut self, _: &SelectNext, _: &mut Window, cx: &mut Context<Self>) {
        let count = self.entries.len();
        let first = self.selected.map_or(0, |index| index + 1);
        self.select_first((0..count).map(|step| (first + step) % count), cx);
    }

    fn select_previous(&mut self, _: &SelectPrevious, _: &mut Window, cx: &mut Context<Self>) {
        let count = self.entries.len();
        let first = self.selected.unwrap_or(0) + count - 1;
        self.select_first((0..count).map(|step| (first + count - step) % count), cx);
    }

    /// Select the first of `indices` that is no heading.
    fn select_first(&mut self, mut indices: impl Iterator<Item = usize>, cx: &mut Context<Self>) {
        if let Some(index) = indices.find(|index| self.entries[*index].run.is_some()) {
            self.select(index, cx);
            self.reveal_selected();
        }
    }

    /// Not for the mouse, whose entries must not move under it.
    fn reveal_selected(&self) {
        if let Some(index) = self.selected {
            self.scroll.scroll_to_item(index);
        }
    }

    /// Close first, so that the entry runs with the focus back where it was.
    fn run(&mut self, index: usize, window: &mut Window, cx: &mut Context<Self>) {
        let Some(run) = self.entries[index].run.clone() else {
            return;
        };
        cx.emit(DismissEvent);
        window.defer(cx, move |window, cx| run(window, cx));
    }

    fn heading(label: &SharedString) -> AnyElement {
        div()
            .px_2()
            .pt_2()
            .pb_1()
            .text_size(SMALL_FONT_SIZE)
            .text_color(theme().faint)
            .child(label.clone())
            .into_any_element()
    }

    fn entry(&self, index: usize, cx: &mut Context<Self>) -> AnyElement {
        let theme = theme();
        let entry = &self.entries[index];
        if entry.run.is_none() {
            return Self::heading(&entry.label);
        }
        let selected = self.selected == Some(index);
        div()
            .id(index)
            .role(Role::MenuItem)
            .aria_label(entry.label.clone())
            .when(selected, |row| row.aria_active_descendant())
            .test_id(format!("menu:{}", entry.label))
            .flex()
            .items_center()
            .justify_between()
            .gap_4()
            .h(px(26.0))
            .px_2()
            .rounded(RADIUS)
            .cursor_pointer()
            .when(selected, |row| row.bg(theme.selected))
            .when(entry.checked, |row| row.text_color(theme.accent))
            .child(entry.label.clone())
            .children(entry.key.clone().map(|key| {
                div()
                    .text_size(SMALL_FONT_SIZE)
                    .text_color(theme.faint)
                    .child(key)
            }))
            .on_mouse_move(cx.listener(move |this, _, _, cx| {
                if this.selected != Some(index) {
                    this.select(index, cx);
                }
            }))
            .on_click(cx.listener(move |this, _, window, cx| this.run(index, window, cx)))
            .into_any_element()
    }
}

impl Render for Menu {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = theme();
        let entries: Vec<_> = (0..self.entries.len())
            .map(|index| self.entry(index, cx))
            .collect();
        div()
            .id("menu")
            .role(Role::Menu)
            .key_context(CONTEXT)
            .track_focus(&self.focus)
            .on_action(cx.listener(Self::select_next))
            .on_action(cx.listener(Self::select_previous))
            .on_action(cx.listener(|this, _: &Confirm, window, cx| {
                if let Some(index) = this.selected {
                    this.run(index, window, cx);
                }
            }))
            .occlude()
            .min_w(px(160.0))
            .max_h(MAX_HEIGHT)
            .overflow_y_scroll()
            .track_scroll(&self.scroll)
            .p_1()
            .rounded(px(6.0))
            .border_1()
            .border_color(theme.border)
            .bg(theme.elevated)
            .shadow_lg()
            .children(entries)
    }
}
