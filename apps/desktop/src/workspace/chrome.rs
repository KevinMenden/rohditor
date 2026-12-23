//! The bars around the content, and the window controls where the desktop leaves them to us.

use gpui::{
    Context, CursorStyle, Decorations, Div, Hsla, IntoElement, MouseButton, ResizeEdge, Role,
    SharedString, Window, div, img, prelude::*, px,
};
use rohditor_core::{HDR_HEADROOM_STOPS_MAX, HDR_HEADROOM_STOPS_MIN};
use rohditor_engine::catalog::CatalogSource;
use rohditor_engine::open_document::{BeforeBaseline, OpenDocument, file_name};
use rohditor_engine::view::ComparisonMode;

use super::Workspace;
use super::views::MainView;
use crate::actions::{
    ActualPixels, ComparePhotos, CompareWith, Export, OpenSettings, Quit, Redo, SetHdrHeadroom,
    SwitchComparedPhoto, ToggleAgentPanel, ToggleClipping, ToggleCommandPalette, ToggleComparison,
    ToggleDevelop, ToggleFiles, ToggleFilmstrip, ToggleHdrHeadroom, ToggleLinkedZoom, Undo,
    ZoomToFit,
};
use crate::assets::Icon;
use crate::session::Session;
use crate::theme::{
    SMALL_FONT_SIZE, STATUS_BAR_HEIGHT, TAB_HEIGHT, TITLE_BAR_HEIGHT, TRAFFIC_LIGHTS_WIDTH,
    color_theme, theme,
};
use crate::ui::button::{command_button, icon_button};
use crate::ui::dropdown::dropdown;
use crate::ui::menu::MenuEntry;
use crate::ui::test_id::TestId as _;
use crate::viewport::Zoom;

const RESIZE_MARGIN: gpui::Pixels = px(5.0);

impl Workspace {
    pub(super) fn title_bar(
        &self,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let theme = theme();
        let session = self.session.read(cx);
        let folder = self.library.read(cx).source().map(CatalogSource::title);
        let edits = session.document().map(|document| &document.edits);
        let can_undo = edits.is_some_and(|edits| edits.can_undo()) || session.tool().is_modified();
        let can_redo = edits.is_some_and(|edits| edits.can_redo()) && !session.tool().is_modified();
        // macOS reports server decorations and draws the traffic lights at the left, except in
        // full screen, where they are hidden.
        let own_controls = matches!(window.window_decorations(), Decorations::Client { .. });
        let traffic_lights = cfg!(target_os = "macos") && !window.is_fullscreen();
        div()
            .id("title-bar")
            .flex()
            .flex_none()
            .items_center()
            .justify_between()
            .h(TITLE_BAR_HEIGHT)
            .px_2()
            .when(traffic_lights, |bar| bar.pl(TRAFFIC_LIGHTS_WIDTH))
            .bg(theme.title_bar)
            .border_b_1()
            .border_color(theme.border)
            .on_mouse_down(MouseButton::Left, |event, window, _| {
                if event.click_count == 2 && cfg!(target_os = "macos") {
                    // Zooms or minimizes, as the user chose in the system settings.
                    window.titlebar_double_click();
                } else if event.click_count == 2 {
                    window.zoom_window();
                } else {
                    window.start_window_move();
                }
            })
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .pl_1()
                    .child(
                        img(crate::app_icon::image(color_theme()))
                            .id("app-icon")
                            .size(crate::app_icon::SIZE),
                    )
                    .child("Rohditor")
                    .child(command_button(
                        "settings",
                        Icon::Settings,
                        OpenSettings,
                        true,
                    ))
                    .children(folder.map(|name| div().text_color(theme.muted).child(name))),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_1()
                    .child(self.view_switch())
                    .child(div().w_2())
                    .child(command_button(
                        "search",
                        Icon::Search,
                        ToggleCommandPalette,
                        true,
                    ))
                    .child(command_button("undo", Icon::Undo, Undo, can_undo))
                    .child(command_button("redo", Icon::Redo, Redo, can_redo))
                    .child(command_button(
                        "export",
                        Icon::Export,
                        Export,
                        session.export_ready() || self.library.read(cx).selected_count() > 1,
                    ))
                    .when(own_controls, |bar| bar.child(window_controls())),
            )
    }

    /// One tab per open photo (or **Virtual copy**); the active one is the photo shown. Without
    /// photos there is no bar.
    pub(super) fn tabs(&self, cx: &mut Context<Self>) -> Option<impl IntoElement + use<>> {
        let theme = theme();
        let session = self.session.read(cx);
        let tabs = session.tabs();
        if tabs.ids().is_empty() {
            return None;
        }
        let active = tabs.active();
        let dirty = session.document().is_some_and(OpenDocument::is_dirty);
        let tabs = tabs.ids().iter().map(|id| {
            let selected = active == Some(id);
            self.photo_tab(id, selected, selected && dirty)
        });
        Some(
            div()
                .id("photo-tabs")
                .flex()
                .flex_none()
                .overflow_x_scroll()
                .h(TAB_HEIGHT)
                .bg(theme.panel)
                .border_b_1()
                .border_color(theme.border)
                .children(tabs),
        )
    }

    /// The tab of `photo`: pressing it opens the photo, its button closes the tab.
    fn photo_tab(
        &self,
        photo: &rohditor_sidecar::PhotoId,
        selected: bool,
        dirty: bool,
    ) -> impl IntoElement + use<> {
        let theme = theme();
        let base = file_name(photo.path());
        let name = match photo.copy_label() {
            Some(label) => format!("{base} ({label})"),
            None => base.clone(),
        };
        let tab_id = match photo.copy() {
            Some(copy) => format!("photo-tab:{base}:copy-{copy}"),
            None => format!("photo-tab:{base}"),
        };
        let close_id = match photo.copy() {
            Some(copy) => format!("close-tab:{base}:copy-{copy}"),
            None => format!("close-tab:{base}"),
        };
        let (session, opened, closed) = (self.session.clone(), photo.clone(), photo.clone());
        let close_session = session.clone();
        div()
            .id(SharedString::from(tab_id.clone()))
            .role(Role::Tab)
            .aria_label(name.clone())
            .aria_selected(selected)
            .test_id(tab_id)
            .flex()
            .flex_none()
            .items_center()
            .gap_2()
            .h_full()
            .pl_3()
            .pr_1()
            .border_r_1()
            .border_color(theme.border)
            .cursor_pointer()
            .when(selected, |tab| tab.bg(theme.editor))
            .when(!selected, |tab| {
                tab.text_color(theme.muted)
                    .hover(move |style| style.bg(theme.hover))
            })
            .on_click(move |_, _, cx| {
                session.update(cx, |session, cx| session.open_photo(opened.clone(), cx));
            })
            .child(
                div()
                    .size(px(6.0))
                    .rounded_full()
                    .when(dirty, |dot| dot.bg(theme.accent)),
            )
            .child(name)
            .child(icon_button(
                close_id,
                Icon::Close,
                "Close",
                true,
                move |_, _, cx| {
                    close_session.update(cx, |session, cx| session.close_tab(&closed, cx));
                },
            ))
    }

    pub(super) fn status_bar(
        &self,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let theme = theme();
        let session = self.session.read(cx);
        let (message, color) = self.status_message(cx);
        let details = session.document().and_then(|document| {
            let (width, height) = session.output_geometry(document)?.output_dimensions();
            Some(format!("{width} × {height}"))
        });
        let zoom = self.viewport.read(cx).zoom(window, cx);
        let editor = self.view == MainView::Editor;
        let text = |text: String| div().text_color(theme.muted).child(text);
        div()
            .flex()
            .flex_none()
            .items_center()
            .justify_between()
            .gap_4()
            .h(STATUS_BAR_HEIGHT)
            .px_2()
            .bg(theme.title_bar)
            .border_t_1()
            .border_color(theme.border)
            .text_size(SMALL_FONT_SIZE)
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .min_w_0()
                    .child(
                        command_button("toggle-files", Icon::Files, ToggleFiles, true)
                            .when(self.files_open, |button| button.bg(theme.selected)),
                    )
                    .child(
                        command_button("toggle-agent", Icon::Agent, ToggleAgentPanel, true)
                            .when(self.agent_open, |button| button.bg(theme.selected)),
                    )
                    .when(editor, |bar| {
                        bar.child(
                            command_button(
                                "toggle-filmstrip",
                                Icon::Filmstrip,
                                ToggleFilmstrip,
                                true,
                            )
                            .when(self.filmstrip_open, |button| button.bg(theme.selected)),
                        )
                    })
                    .children(self.batch_status(cx))
                    .children(self.merge_status(cx))
                    .child(div().min_w_0().truncate().text_color(color).child(message)),
            )
            .child(
                div()
                    .flex()
                    .flex_none()
                    .items_center()
                    .gap_3()
                    // What is about the photo in the editor.
                    .when(editor, |bar| {
                        bar.children(self.rating_control(cx))
                            .children(details.map(text))
                            .children(zoom.map(|zoom| self.zoom_dropdown(zoom.label())))
                            .when(session.document().is_some(), |bar| {
                                bar.child(self.comparison_dropdown(session))
                            })
                            .child(
                                command_button(
                                    "toggle-clipping",
                                    Icon::Clipping,
                                    ToggleClipping,
                                    session.clipping_available(),
                                )
                                .when(session.clipping_shown(), |button| button.bg(theme.selected)),
                            )
                            .child(
                                command_button(
                                    "toggle-hdr-headroom",
                                    Icon::Hdr,
                                    ToggleHdrHeadroom,
                                    true,
                                )
                                .when(session.hdr_headroom_shown(), |button| {
                                    button.bg(theme.selected)
                                }),
                            )
                            .when(session.hdr_headroom_shown(), |bar| {
                                bar.child(self.hdr_headroom_dropdown(session.hdr_headroom_stops()))
                            })
                    })
                    .child(text(session.processor()))
                    .when(editor, |bar| {
                        bar.child(
                            command_button("toggle-develop", Icon::Sliders, ToggleDevelop, true)
                                .when(self.develop_open, |button| button.bg(theme.selected)),
                        )
                    }),
            )
    }

    /// Before/after: the mode shown, and every mode to choose; the shown one turns it off. Then
    /// what the before shows, and the comparison of two photos with its own commands.
    fn comparison_dropdown(&self, session: &Session) -> impl IntoElement + use<> {
        let photos = session.candidate().is_some();
        let mode = session.comparison().mode().filter(|_| !photos);
        let baseline = session.compared_with();
        let linked = session.comparison().is_linked();
        let value = if photos && linked {
            "Two photos"
        } else if photos {
            "Two photos, unlinked"
        } else {
            mode.map_or("Compare", ComparisonMode::label)
        };
        dropdown(
            "compare",
            "Compare",
            value,
            self.overlays.clone(),
            move |_, _| {
                let modes = ComparisonMode::ALL.into_iter().map(|one| {
                    MenuEntry::command(ToggleComparison(one)).checked(mode == Some(one))
                });
                let baselines = [BeforeBaseline::Default, BeforeBaseline::AtOpen]
                    .into_iter()
                    .map(|one| MenuEntry::command(CompareWith(one)).checked(baseline == one));
                let pair = MenuEntry::command(ComparePhotos).checked(photos);
                let pair_only = photos.then(|| {
                    [
                        MenuEntry::command(SwitchComparedPhoto),
                        MenuEntry::command(ToggleLinkedZoom).checked(linked),
                    ]
                });
                modes
                    .chain(baselines)
                    .chain([pair])
                    .chain(pair_only.into_iter().flatten())
                    .collect()
            },
        )
    }

    fn hdr_headroom_dropdown(&self, stops: u8) -> impl IntoElement + use<> {
        let value = if stops == 1 {
            "1 stop".to_owned()
        } else {
            format!("{stops} stops")
        };
        dropdown(
            "hdr-headroom",
            "HDR headroom",
            value,
            self.overlays.clone(),
            move |_, _| {
                (HDR_HEADROOM_STOPS_MIN..=HDR_HEADROOM_STOPS_MAX)
                    .map(|one| MenuEntry::command(SetHdrHeadroom(one)).checked(one == stops))
                    .collect()
            },
        )
    }

    fn zoom_dropdown(&self, zoom: String) -> impl IntoElement + use<> {
        let viewport = self.viewport.clone();
        dropdown(
            "zoom",
            "Zoom",
            zoom,
            self.overlays.clone(),
            move |window, cx| {
                let zoom = viewport.read(cx).zoom(window, cx);
                vec![
                    MenuEntry::command(ZoomToFit).checked(zoom.is_some_and(|zoom| zoom.fit)),
                    MenuEntry::command(ActualPixels)
                        .checked(zoom.is_some_and(Zoom::is_actual_size)),
                ]
            },
        )
    }

    /// The most important thing to say about the open photo.
    fn status_message(&self, cx: &Context<Self>) -> (String, Hsla) {
        let theme = theme();
        let session = self.session.read(cx);
        let Some(document) = session.document() else {
            return (String::new(), theme.muted);
        };
        let plugin_warnings = document
            .plugin_warnings(session.plugins())
            .iter()
            .map(ToString::to_string)
            .collect::<Vec<_>>()
            .join(" ");
        let busy = document
            .export_status
            .as_ref()
            .map(|export| &export.detail)
            .or(document.open_status.as_ref())
            .or(document.preview.status.as_ref().map(|(_, detail)| detail));
        if let Some(error) = &document.error {
            (error.clone(), theme.error)
        } else if let Some(busy) = busy {
            (format!("{busy}…"), theme.muted)
        } else if !plugin_warnings.is_empty() {
            let warning = match &document.warning {
                Some(warning) => format!("{warning} {plugin_warnings}"),
                None => plugin_warnings,
            };
            (warning, theme.warning)
        } else if let Some(warning) = &document.warning {
            (warning.clone(), theme.warning)
        } else {
            (String::new(), theme.muted)
        }
    }
}

fn window_controls() -> impl IntoElement {
    div()
        .flex()
        .items_center()
        .gap_1()
        .pl_2()
        .child(icon_button(
            "minimize",
            Icon::Minimize,
            "Minimize",
            true,
            |_, window, _| {
                window.minimize_window();
            },
        ))
        .child(icon_button(
            "maximize",
            Icon::Maximize,
            "Maximize",
            true,
            |_, window, _| {
                window.zoom_window();
            },
        ))
        .child(command_button("close-window", Icon::Close, Quit, true))
}

/// Grab areas along the window border, where the desktop does not provide them.
pub(super) fn resize_edges(window: &Window) -> Vec<Div> {
    let client = matches!(window.window_decorations(), Decorations::Client { .. });
    if !client || window.is_maximized() || window.is_fullscreen() {
        return Vec::new();
    }
    let edge = |edge: ResizeEdge, cursor: CursorStyle| {
        div()
            .absolute()
            .cursor(cursor)
            .on_mouse_down(MouseButton::Left, move |_, window, cx| {
                window.start_window_resize(edge);
                cx.stop_propagation();
            })
    };
    let m = RESIZE_MARGIN;
    vec![
        edge(ResizeEdge::Top, CursorStyle::ResizeUpDown)
            .top_0()
            .left_0()
            .right_0()
            .h(m),
        edge(ResizeEdge::Bottom, CursorStyle::ResizeUpDown)
            .bottom_0()
            .left_0()
            .right_0()
            .h(m),
        edge(ResizeEdge::Left, CursorStyle::ResizeLeftRight)
            .left_0()
            .top_0()
            .bottom_0()
            .w(m),
        edge(ResizeEdge::Right, CursorStyle::ResizeLeftRight)
            .right_0()
            .top_0()
            .bottom_0()
            .w(m),
        edge(ResizeEdge::BottomRight, CursorStyle::ResizeUpLeftDownRight)
            .right_0()
            .bottom_0()
            .size(m * 2.0),
    ]
}
