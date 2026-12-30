//! The settings dialog, after Zed's: a sidebar of sections and sub-sections next to a
//! searchable pane of rows (title, description and control). A change is used and saved at once;
//! there is nothing to apply.

mod agent_command;
mod agents;
mod credits;
mod entries;
mod library;
mod models;
mod plugins;
mod publish;
mod sidebar;

use std::collections::HashSet;

use gpui::{
    App, Context, DismissEvent, Entity, EventEmitter, FocusHandle, Focusable, IntoElement, Render,
    Role, ScrollHandle, SharedString, Window, div, point, prelude::*, px,
};
use rohditor_core::OutputPolicy;
use rohditor_demosaic::DemosaicAlgorithm;
use rohditor_engine::models::ModelRole;
use rohditor_engine::settings::{AppSettings, ColorTheme};

use crate::assets::Icon;
use crate::library::Library;
use crate::session::{ModelInstall, Session};
use crate::theme::{RADIUS, SMALL_FONT_SIZE, theme};
use crate::ui::button::{icon, icon_button};
use crate::ui::choice::choice_except;
use crate::ui::keys::Cancel;
use crate::ui::test_id::TestId as _;
use crate::ui::text_input::{Changed, TextInput};
use crate::ui::toggle::switch;
use agents::AgentInputs;
use credits::{CreditInputs, text_field};
use entries::{SectionId, Setting, SubsectionId};
use sidebar::SidebarState;

/// The demosaic algorithms to choose from, also in the command palette.
pub const DEMOSAICS: [(DemosaicAlgorithm, &str); 4] = [
    (DemosaicAlgorithm::MalvarHeCutler, "Malvar-He-Cutler"),
    (DemosaicAlgorithm::Rcd, "RCD"),
    (DemosaicAlgorithm::Amaze, "AMaZE"),
    (DemosaicAlgorithm::Neural, "Neural"),
];
pub const COLOR_THEMES: [(ColorTheme, &str); 4] = [
    (ColorTheme::Violet, "Violet"),
    (ColorTheme::Ocean, "Ocean"),
    (ColorTheme::Citrus, "Citrus"),
    (ColorTheme::Ember, "Ember"),
];
const GAMUT_POLICIES: [(OutputPolicy, &str); 2] = [
    (OutputPolicy::ClipToSrgb, "Clip"),
    (OutputPolicy::ChromaCompressToSrgb, "Chroma compress"),
];

const DIALOG_WIDTH: gpui::Pixels = px(820.0);
const BODY_HEIGHT: gpui::Pixels = px(480.0);

pub struct SettingsDialog {
    session: Entity<Session>,
    library: Entity<Library>,
    search: Entity<TextInput>,
    active_section: SectionId,
    active_subsection: Option<SubsectionId>,
    collapsed: HashSet<SectionId>,
    content_scroll: ScrollHandle,
    credits: CreditInputs,
    agent: AgentInputs,
}

impl EventEmitter<DismissEvent> for SettingsDialog {}

impl Focusable for SettingsDialog {
    /// The search has the focus when the dialog opens.
    fn focus_handle(&self, cx: &App) -> FocusHandle {
        self.search.focus_handle(cx)
    }
}

impl SettingsDialog {
    pub fn new(session: Entity<Session>, library: Entity<Library>, cx: &mut Context<Self>) -> Self {
        let search = cx.new(|cx| TextInput::new("Search settings", "Search…", String::new(), cx));
        cx.subscribe(&search, |this, _, _: &Changed, cx| {
            this.content_scroll.set_offset(point(px(0.0), px(0.0)));
            cx.notify();
        })
        .detach();
        // Settings change through the session; library folders and index status change through Library.
        cx.observe(&session, |_, _, cx| cx.notify()).detach();
        cx.observe(&library, |_, _, cx| cx.notify()).detach();
        let credits = CreditInputs::new(&session, cx);
        let agent = AgentInputs::new(&session, cx);
        Self {
            session,
            library,
            search,
            active_section: SectionId::Appearance,
            active_subsection: None,
            collapsed: HashSet::new(),
            content_scroll: ScrollHandle::new(),
            credits,
            agent,
        }
    }

    /// Escape cancels plugin confirmation/review first, then clears search, then closes.
    fn cancel(&mut self, cx: &mut Context<Self>) {
        if self
            .session
            .update(cx, |session, cx| session.cancel_plugin_operation(cx))
        {
            return;
        }
        if self.search.read(cx).text().is_empty() {
            cx.emit(DismissEvent);
        } else {
            self.search.update(cx, |search, cx| search.clear(cx));
        }
    }

    pub(super) fn select_section(&mut self, section: SectionId, cx: &mut Context<Self>) {
        self.clear_search_if_active(cx);
        self.active_section = section;
        self.active_subsection = None;
        self.collapsed.remove(&section);
        self.content_scroll.set_offset(point(px(0.0), px(0.0)));
        cx.notify();
    }

    pub(super) fn select_subsection(
        &mut self,
        section: SectionId,
        subsection: SubsectionId,
        cx: &mut Context<Self>,
    ) {
        self.clear_search_if_active(cx);
        self.active_section = section;
        self.active_subsection = Some(subsection);
        self.collapsed.remove(&section);
        // Child 0 is the section heading; sub-sections start at index 1.
        if let Some(index) = entries::section(section).subsection_index(subsection) {
            self.content_scroll.scroll_to_item(index + 1);
        }
        cx.notify();
    }

    pub(super) fn toggle_section_collapsed(&mut self, section: SectionId, cx: &mut Context<Self>) {
        if !self.collapsed.remove(&section) {
            self.collapsed.insert(section);
        }
        cx.notify();
    }

    fn clear_search_if_active(&self, cx: &mut Context<Self>) {
        if !self.search.read(cx).text().is_empty() {
            self.search.update(cx, |search, cx| search.clear(cx));
        }
    }

    /// What a control does: change one setting.
    fn change<T: 'static>(
        &self,
        set: fn(&mut AppSettings, T),
    ) -> impl Fn(T, &mut Window, &mut App) + 'static {
        let session = self.session.clone();
        move |value, _, cx| {
            session.update(cx, |session, cx| {
                session.change_settings(|settings| set(settings, value), cx);
            });
        }
    }

    fn header(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let theme = theme();
        let search = div()
            .test_id("settings-search")
            .relative()
            .flex()
            .flex_1()
            .items_center()
            .gap_1()
            .px_1p5()
            .h(px(28.0))
            .rounded(RADIUS)
            .bg(theme.editor)
            .child(icon(Icon::Search, theme.faint))
            .child(div().flex_1().min_w_0().child(self.search.clone()));
        div()
            .flex()
            .flex_none()
            .items_center()
            .gap_3()
            .px_4()
            .py_3()
            .border_b_1()
            .border_color(theme.border)
            .child(div().flex_none().child("Settings"))
            .child(search)
            .child(icon_button(
                "close-settings",
                Icon::Close,
                "Close",
                true,
                cx.listener(|_, _, _, cx| cx.emit(DismissEvent)),
            ))
    }

    /// The right pane: either the selected section's sub-sections, or all matching settings when
    /// searching.
    fn content(&self, query: &str, cx: &mut Context<Self>) -> Vec<gpui::AnyElement> {
        if query.is_empty() {
            self.active_section_content(cx)
        } else {
            self.search_results(query, cx)
        }
    }

    fn active_section_content(&self, cx: &mut Context<Self>) -> Vec<gpui::AnyElement> {
        let section = entries::section(self.active_section);
        let mut children = Vec::with_capacity(section.subsections.len() + 1);
        children.push(section_heading(section.title, true).into_any_element());
        for subsection in section.subsections {
            let highlighted = self.active_subsection == Some(subsection.id);
            let rows: Vec<gpui::AnyElement> = subsection
                .settings
                .iter()
                .map(|&setting| self.row(setting, cx).into_any_element())
                .collect();
            children.push(
                div()
                    .flex()
                    .flex_col()
                    .child(subsection_heading(subsection.title, highlighted))
                    .children(rows)
                    .into_any_element(),
            );
        }
        children
    }

    fn search_results(&self, query: &str, cx: &mut Context<Self>) -> Vec<gpui::AnyElement> {
        let matches = entries::search_sections(query);
        if matches.is_empty() {
            return vec![
                div()
                    .py_6()
                    .text_center()
                    .text_color(theme().muted)
                    .child("No settings match the search.")
                    .into_any_element(),
            ];
        }
        let mut shown = Vec::new();
        for (index, group) in matches.into_iter().enumerate() {
            shown.push(section_heading(group.section.title, index == 0).into_any_element());
            for sub in group.subsections {
                shown.push(subsection_heading(sub.subsection.title, false).into_any_element());
                for setting in sub.settings {
                    shown.push(self.row(setting, cx).into_any_element());
                }
            }
        }
        shown
    }

    fn row(&self, setting: Setting, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let theme = theme();
        let session = self.session.read(cx);
        let note = match setting {
            Setting::Demosaic => Some(session.neural_unavailable().map_or_else(
                || {
                    SharedString::from(
                        "Neural demosaics and denoises in the background; the preview shows \
                         AMaZE until it is ready.",
                    )
                },
                |reason| {
                    if matches!(
                        session.model_install(),
                        Some(ModelInstall::Installed {
                            role: ModelRole::Demosaic,
                            ..
                        })
                    ) || session
                        .models()
                        .for_role(ModelRole::Demosaic)
                        .next()
                        .is_some()
                    {
                        "Neural can be chosen after Rohditor restarts with the installed model."
                            .into()
                    } else {
                        format!(
                            "Neural is unavailable: {reason}. Install a model in Neural Models."
                        )
                        .into()
                    }
                },
            )),
            Setting::NeuralModel => Some(models::summary_note(session)),
            Setting::Plugins => Some(plugins::summary_note(session)),
            Setting::SearchIndex => Some(library::index_summary_note(self.library.read(cx))),
            _ => None,
        };
        let extra = match setting {
            Setting::NeuralModel => models::models_list(&self.session, session),
            Setting::Plugins => plugins::plugins_list(&self.session, session),
            Setting::CustomAgent => Some(self.custom_agent_fields(cx)),
            Setting::LibraryFolders => library::folders_list(&self.library, self.library.read(cx)),
            Setting::PublishFolder => publish::folder_line(&self.session, session),
            _ => None,
        };
        let text = div()
            .flex()
            .flex_col()
            .flex_1()
            .min_w_0()
            .gap_0p5()
            .child(setting.title())
            .child(
                div()
                    .text_size(SMALL_FONT_SIZE)
                    .text_color(theme.muted)
                    .child(setting.description()),
            )
            .children(note.map(|note| {
                div()
                    .text_size(SMALL_FONT_SIZE)
                    .text_color(theme.faint)
                    .child(note)
            }));
        let header_row = div()
            .flex()
            .items_start()
            .justify_between()
            .gap_6()
            .child(text)
            .child(
                div()
                    .flex()
                    .flex_none()
                    .justify_end()
                    .max_w(px(340.0))
                    .child(self.control(setting, cx)),
            );
        div()
            .test_id(format!("setting:{}", setting.title()))
            .relative()
            .flex()
            .flex_col()
            .py_2()
            .child(header_row)
            .children(extra)
    }

    fn control(&self, setting: Setting, cx: &mut Context<Self>) -> gpui::AnyElement {
        let session = self.session.read(cx);
        let settings = session.settings();
        match setting {
            Setting::ColorTheme => choice_except(
                "color-theme",
                setting.title(),
                &COLOR_THEMES,
                &[],
                settings.color_theme(),
                self.change(AppSettings::set_color_theme),
            )
            .justify_end()
            .into_any_element(),
            Setting::Demosaic => {
                let unavailable: &[DemosaicAlgorithm] = if session.neural_unavailable().is_some() {
                    &[DemosaicAlgorithm::Neural]
                } else {
                    &[]
                };
                choice_except(
                    "demosaic",
                    setting.title(),
                    &DEMOSAICS,
                    unavailable,
                    settings.demosaic(),
                    self.change(AppSettings::set_demosaic),
                )
                .justify_end()
                .into_any_element()
            }
            Setting::NeuralModel => models::install_button(
                &self.session,
                session.model_install() == Some(&ModelInstall::Installing),
            ),
            Setting::Plugins => {
                plugins::install_button(&self.session, session.plugin_operation_active())
            }
            // The agent's fields are below the row.
            Setting::CustomAgent => div().into_any_element(),
            Setting::OutputGamut => choice_except(
                "output-gamut",
                setting.title(),
                &GAMUT_POLICIES,
                &[],
                settings.output_policy(),
                self.change(AppSettings::set_output_policy),
            )
            .justify_end()
            .into_any_element(),
            Setting::AutoNoiseReduction => self.switch(
                "auto-noise-reduction",
                setting,
                settings.auto_noise_reduction(),
                AppSettings::set_auto_noise_reduction,
            ),
            Setting::AllowAgentEdits => self.switch(
                "allow-agent-edits",
                setting,
                settings.allow_agent_edits(),
                AppSettings::set_allow_agent_edits,
            ),
            Setting::LibraryFolders => library::add_folder_button(&self.library),
            Setting::SearchIndex => {
                let scanning = self.library.read(cx).index_state().scanning;
                library::index_buttons(&self.library, scanning)
            }
            Setting::AutoAdvance => self.switch(
                "auto-advance",
                setting,
                settings.auto_advance(),
                AppSettings::set_auto_advance,
            ),
            Setting::WriteXmpSidecars => self.switch(
                "write-xmp-sidecars",
                setting,
                settings.write_xmp_sidecars(),
                AppSettings::set_write_xmp_sidecars,
            ),
            Setting::WriteSmartPreviews => self.switch(
                "write-smart-previews",
                setting,
                settings.write_smart_previews(),
                AppSettings::set_write_smart_previews,
            ),
            Setting::DefaultCreator => text_field(&self.credits.creator, "default-creator"),
            Setting::DefaultCopyright => text_field(&self.credits.copyright, "default-copyright"),
            Setting::PublishFolder => publish::choose_button(&self.session),
            Setting::CpuOnly => self.switch(
                "cpu-only",
                setting,
                settings.cpu_only(),
                AppSettings::set_cpu_only,
            ),
        }
    }

    fn switch(
        &self,
        id: &'static str,
        setting: Setting,
        on: bool,
        set: fn(&mut AppSettings, bool),
    ) -> gpui::AnyElement {
        let change = self.change(set);
        switch(id, setting.title(), on, move |window, cx| {
            change(!on, window, cx);
        })
        .into_any_element()
    }
}

impl Render for SettingsDialog {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = theme();
        let query = self.search.read(cx).text().to_owned();
        let sidebar_state = SidebarState {
            active_section: self.active_section,
            active_subsection: self.active_subsection,
            collapsed: &self.collapsed,
            query: &query,
        };
        let warning = self.session.read(cx).settings_warning().map(|warning| {
            div()
                .test_id("settings-warning")
                .relative()
                .px_4()
                .py_2()
                .border_t_1()
                .border_color(theme.border)
                .text_size(SMALL_FONT_SIZE)
                .text_color(theme.warning)
                .child(warning.to_owned())
        });
        div()
            .id("settings-dialog")
            .role(Role::Dialog)
            .aria_label("Settings")
            .test_id("settings-dialog")
            .on_action(cx.listener(|this, _: &Cancel, _, cx| this.cancel(cx)))
            .w(DIALOG_WIDTH)
            .flex()
            .flex_col()
            .rounded(px(8.0))
            .overflow_hidden()
            .border_1()
            .border_color(theme.border)
            .bg(theme.elevated)
            .shadow_lg()
            .child(self.header(cx))
            .child(
                div()
                    .flex()
                    .flex_none()
                    .h(BODY_HEIGHT)
                    .child(sidebar::sidebar(&sidebar_state, cx))
                    .child(
                        div()
                            .id("settings-list")
                            .track_scroll(&self.content_scroll)
                            .flex()
                            .flex_col()
                            .flex_1()
                            .min_w_0()
                            .h_full()
                            .overflow_y_scroll()
                            .px_5()
                            .py_4()
                            .children(self.content(&query, cx)),
                    ),
            )
            .children(warning)
    }
}

fn section_heading(title: &'static str, first: bool) -> impl IntoElement {
    div()
        .when(!first, |heading| heading.pt_5())
        .pb_1()
        .text_size(px(16.0))
        .text_color(theme().text)
        .child(title)
}

fn subsection_heading(title: &'static str, highlighted: bool) -> impl IntoElement {
    let theme = theme();
    div()
        .test_id(format!("settings-heading:{title}"))
        .pt_3()
        .pb_1()
        .mb_1()
        .border_b_1()
        .border_color(if highlighted {
            theme.accent
        } else {
            theme.border
        })
        .text_size(SMALL_FONT_SIZE)
        .text_color(if highlighted { theme.text } else { theme.muted })
        .child(title)
}
