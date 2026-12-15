//! The left navigation sidebar of the settings dialog: collapsible sections with indented
//! sub-sections, after Zed's settings UI.

use std::collections::HashSet;

use gpui::{Context, IntoElement, MouseButton, Role, SharedString, div, prelude::*, px};

use super::SettingsDialog;
use super::entries::{SectionDef, SectionId, SubsectionDef, SubsectionId, visible_sections};
use crate::assets::Icon;
use crate::theme::{RADIUS, SMALL_FONT_SIZE, theme};
use crate::ui::button::icon;
use crate::ui::test_id::TestId as _;

const SIDEBAR_WIDTH: gpui::Pixels = px(200.0);

pub(super) struct SidebarState<'a> {
    pub active_section: SectionId,
    pub active_subsection: Option<SubsectionId>,
    pub collapsed: &'a HashSet<SectionId>,
    pub query: &'a str,
}

pub(super) fn sidebar(
    state: &SidebarState<'_>,
    cx: &mut Context<SettingsDialog>,
) -> impl IntoElement + use<> {
    let theme = theme();
    let mut items = Vec::new();
    for section in visible_sections() {
        items.push(section_group(section, state, cx).into_any_element());
    }
    div()
        .id("settings-sidebar")
        .role(Role::Navigation)
        .aria_label("Settings sections")
        .test_id("settings-sidebar")
        .flex()
        .flex_col()
        .flex_none()
        .gap_0p5()
        .w(SIDEBAR_WIDTH)
        .h_full()
        .overflow_y_scroll()
        .p_2()
        .bg(theme.panel)
        .border_r_1()
        .border_color(theme.border)
        .children(items)
}

fn section_group(
    section: &'static SectionDef,
    state: &SidebarState<'_>,
    cx: &mut Context<SettingsDialog>,
) -> impl IntoElement + use<> {
    let searching = !state.query.is_empty();
    let section_matches = !searching || section.matches(state.query);
    let collapsed = state.collapsed.contains(&section.id);
    // While searching, reveal matching sub-sections so the user can see where matches live.
    let expanded = !collapsed || (searching && section_matches);
    let mut group = div().flex().flex_col().gap_0p5().child(section_row(
        section,
        state,
        expanded,
        section_matches,
        cx,
    ));
    if expanded {
        for subsection in section.subsections {
            group = group.child(subsection_row(section, subsection, state, cx));
        }
    }
    group
}

fn section_row(
    section: &'static SectionDef,
    state: &SidebarState<'_>,
    expanded: bool,
    matches: bool,
    cx: &mut Context<SettingsDialog>,
) -> impl IntoElement + use<> {
    let theme = theme();
    let searching = !state.query.is_empty();
    let selected =
        !searching && state.active_section == section.id && state.active_subsection.is_none();
    let has_active_child =
        !searching && state.active_section == section.id && state.active_subsection.is_some();
    let text_color = if selected || has_active_child {
        theme.text
    } else if matches {
        theme.muted
    } else {
        theme.faint
    };
    let chevron_icon = if expanded {
        Icon::ChevronDown
    } else {
        Icon::ChevronRight
    };
    let section_id = section.id;
    let chevron = div()
        .id(SharedString::from(format!(
            "settings-toggle:{}",
            section.title
        )))
        .role(Role::Button)
        .aria_label(format!("Toggle {}", section.title))
        .aria_expanded(expanded)
        .test_id(format!("settings-toggle:{}", section.title))
        .flex()
        .flex_none()
        .items_center()
        .justify_center()
        .size(px(18.0))
        .rounded(RADIUS)
        .cursor_pointer()
        .hover(move |style| style.bg(theme.hover))
        .on_mouse_down(MouseButton::Left, |_, window, cx| {
            window.prevent_default();
            cx.stop_propagation();
        })
        .on_click(cx.listener(move |this, _, _, cx| {
            this.toggle_section_collapsed(section_id, cx);
        }))
        .child(icon(chevron_icon, theme.faint));

    div()
        .id(SharedString::from(format!(
            "settings-section:{}",
            section.title
        )))
        .role(Role::Button)
        .aria_label(section.title)
        .aria_selected(selected)
        .aria_expanded(expanded)
        .test_id(format!("settings-section:{}", section.title))
        .tab_index(0)
        .relative()
        .flex()
        .items_center()
        .gap_1()
        .h(px(28.0))
        .px_1p5()
        .rounded(RADIUS)
        .border_1()
        .border_color(gpui::transparent_black())
        .focus_visible(move |style| style.border_color(theme.accent))
        .cursor_pointer()
        .text_color(text_color)
        .when(selected, |row| row.bg(theme.selected))
        .when(!selected, |row| {
            row.hover(move |style| style.bg(theme.hover))
        })
        .on_mouse_down(MouseButton::Left, |_, window, _| window.prevent_default())
        .on_click(cx.listener(move |this, _, _, cx| {
            this.select_section(section_id, cx);
        }))
        .child(chevron)
        .child(div().min_w_0().truncate().child(section.title))
}

fn subsection_row(
    section: &'static SectionDef,
    subsection: &'static SubsectionDef,
    state: &SidebarState<'_>,
    cx: &mut Context<SettingsDialog>,
) -> impl IntoElement + use<> {
    let theme = theme();
    let searching = !state.query.is_empty();
    let matches = !searching || subsection.matches(section.title, state.query);
    let selected = !searching
        && state.active_section == section.id
        && state.active_subsection == Some(subsection.id);
    let text_color = if selected {
        theme.text
    } else if matches {
        theme.muted
    } else {
        theme.faint
    };
    let section_id = section.id;
    let subsection_id = subsection.id;
    div()
        .id(SharedString::from(format!(
            "settings-subsection:{}",
            subsection.title
        )))
        .role(Role::Button)
        .aria_label(subsection.title)
        .aria_selected(selected)
        .test_id(format!("settings-subsection:{}", subsection.title))
        .tab_index(0)
        .relative()
        .flex()
        .items_center()
        .h(px(26.0))
        .pl(px(28.0))
        .pr_2()
        .rounded(RADIUS)
        .border_1()
        .border_color(gpui::transparent_black())
        .focus_visible(move |style| style.border_color(theme.accent))
        .cursor_pointer()
        .text_size(SMALL_FONT_SIZE)
        .text_color(text_color)
        .when(selected, |row| row.bg(theme.selected))
        .when(!selected, |row| {
            row.hover(move |style| style.bg(theme.hover))
        })
        .on_mouse_down(MouseButton::Left, |_, window, _| window.prevent_default())
        .on_click(cx.listener(move |this, _, _, cx| {
            this.select_subsection(section_id, subsection_id, cx);
        }))
        .child(div().min_w_0().truncate().child(subsection.title))
}
