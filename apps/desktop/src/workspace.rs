//! The window: title bar, docks, tab, viewport and status bar.

mod actions;
mod agent_dock;
mod batch_status;
mod chrome;
mod compare;
mod conflict_copies;
mod copy_paste;
mod left_dock;
mod marking;
mod masks;
mod merge;
mod notifications;
mod peek;
mod plugin_commands;
mod preset_batch;
mod preset_import;
mod retouch;
mod smart_previews;
mod tools;
mod views;
mod window_controls;

#[cfg(test)]
pub use peek::{HOLD as PEEK_HOLD, REPEAT_GAP as PEEK_REPEAT_GAP};

use gpui::{
    App, Context, CursorStyle, Entity, FocusHandle, Focusable, IntoElement, KeyContext,
    MouseButton, PathPromptOptions, Render, Role, StyleRefinement, Subscription, Window, div,
    prelude::*,
};

use rohditor_demosaic::DemosaicAlgorithm;
use rohditor_engine::open_document::{BeforeBaseline, file_name};
use rohditor_engine::tools::{MaskToolSession, ToolKind};

use crate::actions::{
    COMPARE_CONTEXT, CROPPING_CONTEXT, GALLERY_CONTEXT, PAINTING_CONTEXT, PHOTO_CONTEXT,
    RETOUCHING_CONTEXT, ToggleCommandPalette, WORKSPACE_CONTEXT,
};
use crate::agent::AgentBridge;
use crate::library::Library;
use crate::panels::agent::AgentPanel;
use crate::panels::albums::{AlbumCommands, AlbumsPanel, EXPORT_RUNNING};
use crate::panels::command_palette::command_palette;
use crate::panels::crop::CropPanel;
use crate::panels::develop::DevelopPanel;
use crate::panels::diagnostics::DiagnosticsPanel;
use crate::panels::export::{BatchSummaryDialog, ExportDialog};
use crate::panels::file_tree::FileTreePanel;
use crate::panels::filmstrip::FilmstripPanel;
use crate::panels::gallery::GalleryPanel;
use crate::panels::masks::MasksPanel;
use crate::panels::retouch::RetouchPanel;
use crate::panels::settings::SettingsDialog;
use crate::session::{
    BatchEnded, EditChangedOnDisk, MergeEnded, PluginCommandFailed, PresetApplied, PresetsImported,
    SaveFailed, Session, SettingsPasted,
};
use crate::theme::{
    AGENT_MAX_WIDTH, AGENT_MIN_WIDTH, AGENT_WIDTH, FILMSTRIP_HEIGHT, UI_FONT_SIZE, theme,
};
use crate::ui::confirm::Confirm;
use crate::ui::overlays::{Overlays, ToastKind};
use crate::ui::resize_handle::PanelWidth;
use crate::ui::search_list::SearchList;
use crate::viewport::Viewport;
use left_dock::LeftTab;
use notifications::Announced;
use views::MainView;

pub struct Workspace {
    session: Entity<Session>,
    library: Entity<Library>,
    agent: AgentBridge,
    files: Entity<FileTreePanel>,
    albums: Entity<AlbumsPanel>,
    album_commands: AlbumCommands,
    agent_panel: Entity<AgentPanel>,
    filmstrip: Entity<FilmstripPanel>,
    gallery: Entity<GalleryPanel>,
    /// Whether the main area shows the editor or the gallery.
    view: MainView,
    /// Where the comparison of two photos was started, which leaving it returns to.
    compared_from: MainView,
    /// The photos selected when that comparison was started, in the order shown.
    compared: Vec<rohditor_sidecar::PhotoId>,
    diagnostics: Entity<DiagnosticsPanel>,
    develop: Entity<DevelopPanel>,
    crop: Entity<CropPanel>,
    masks: Entity<MasksPanel>,
    retouch: Entity<RetouchPanel>,
    viewport: Entity<Viewport>,
    overlays: Entity<Overlays>,
    announced: Announced,
    files_open: bool,
    /// Whether the agent dock is shown, beside the left dock.
    agent_open: bool,
    agent_width: PanelWidth,
    left_tab: LeftTab,
    /// Whether the left dock has the diagnostics tab.
    diagnostics_open: bool,
    filmstrip_open: bool,
    develop_open: bool,
    focus: FocusHandle,
    peek: peek::Peek,
    _peek_key: Vec<Subscription>,
}

impl Focusable for Workspace {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

impl Workspace {
    pub fn new(
        session: Entity<Session>,
        library: Entity<Library>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let focus = cx.focus_handle();
        focus.focus(window, cx);
        // The focused control went away.
        cx.on_focus_lost(window, |this, window, cx| this.focus.focus(window, cx))
            .detach();
        let this = cx.entity();
        window.on_window_should_close(cx, move |window, cx| {
            this.update(cx, |this, cx| this.may_quit(window, cx))
        });
        let overlays = cx.new(|_| Overlays::default());
        // An open menu or dialog changes which keys work here.
        cx.observe(&overlays, |_, _, cx| cx.notify()).detach();
        cx.observe_in(&session, window, |this, session, window, cx| {
            this.agent.sync(cx);
            this.announce(cx);
            let title = session.read(cx).document().map_or_else(
                || "Rohditor".to_owned(),
                |d| format!("{} — Rohditor", d.file_name()),
            );
            window.set_window_title(&title);
            cx.notify();
        })
        .detach();
        cx.observe(&library, |_, _, cx| cx.notify()).detach();
        cx.subscribe_in(
            &session,
            window,
            |this, _, ended: &BatchEnded, window, cx| {
                this.batch_ended(ended, window, cx);
            },
        )
        .detach();
        cx.subscribe_in(
            &session,
            window,
            |this, _, SettingsPasted(photos), window, cx| {
                this.settings_pasted(photos, window, cx);
            },
        )
        .detach();
        cx.subscribe_in(
            &session,
            window,
            |this, _, PresetApplied(result), window, cx| {
                this.preset_applied(result, window, cx);
            },
        )
        .detach();
        cx.subscribe_in(
            &session,
            window,
            |this, _, PresetsImported(result), window, cx| {
                this.presets_imported(result, window, cx);
            },
        )
        .detach();
        cx.subscribe(&session, |this, _, MergeEnded(outcome), cx| {
            this.merge_ended(outcome, cx);
        })
        .detach();
        cx.subscribe(&session, |this, _, change: &EditChangedOnDisk, cx| {
            this.announce_disk_change(change, cx);
        })
        .detach();
        cx.subscribe(&session, |this, _, PluginCommandFailed(text), cx| {
            this.toast_failure(Err(text.clone()), cx);
        })
        .detach();
        cx.subscribe(&session, |this, _, SaveFailed(text), cx| {
            this.toast_failure(Err(text.clone()), cx);
        })
        .detach();
        let album_commands = AlbumCommands {
            library: library.clone(),
            session: session.clone(),
            overlays: overlays.clone(),
        };
        // Why the settings in use are not the saved ones, for example a missing neural model.
        if let Some(warning) = session.read(cx).settings_warning() {
            let warning = warning.to_owned();
            overlays.update(cx, |overlays, cx| {
                overlays.toast(ToastKind::Error, warning, cx);
            });
        }
        Self {
            agent: AgentBridge::new(session.clone(), library.clone(), cx),
            albums: cx.new(|cx| AlbumsPanel::new(album_commands.clone(), cx)),
            album_commands,
            agent_panel: cx
                .new(|cx| AgentPanel::new(session.clone(), library.clone(), overlays.clone(), cx)),
            files: cx.new(|cx| {
                FileTreePanel::new(session.clone(), library.clone(), overlays.clone(), cx)
            }),
            filmstrip: cx.new(|cx| {
                FilmstripPanel::new(session.clone(), library.clone(), overlays.clone(), cx)
            }),
            gallery: cx
                .new(|cx| GalleryPanel::new(&session, library.clone(), overlays.clone(), cx)),
            view: MainView::default(),
            compared_from: MainView::default(),
            compared: Vec::new(),
            diagnostics: cx.new(|cx| {
                DiagnosticsPanel::new(session.clone(), library.clone(), overlays.clone(), cx)
            }),
            develop: cx.new(|cx| {
                DevelopPanel::new(
                    session.clone(),
                    library.clone(),
                    overlays.clone(),
                    window,
                    cx,
                )
            }),
            crop: cx.new(|cx| CropPanel::new(session.clone(), overlays.clone(), cx)),
            masks: cx.new(|cx| MasksPanel::new(session.clone(), overlays.clone(), cx)),
            retouch: cx.new(|cx| RetouchPanel::new(session.clone(), overlays.clone(), cx)),
            viewport: cx.new(|cx| Viewport::new(session.clone(), library.clone(), cx)),
            session,
            library,
            overlays,
            announced: Announced::default(),
            files_open: true,
            agent_open: false,
            agent_width: PanelWidth::new(AGENT_WIDTH, AGENT_MIN_WIDTH, AGENT_MAX_WIDTH),
            left_tab: LeftTab::Files,
            diagnostics_open: false,
            filmstrip_open: true,
            develop_open: true,
            focus,
            peek: peek::Peek::default(),
            _peek_key: Self::watch_peek_key(window, cx),
        }
    }

    pub fn process_agent_requests(&mut self, cx: &mut Context<Self>) {
        self.agent.process(cx);
    }

    fn prompt(&mut self, folder: bool, cx: &mut Context<Self>) {
        let chosen = cx.prompt_for_paths(PathPromptOptions {
            files: !folder,
            directories: folder,
            multiple: false,
            prompt: None,
        });
        let (session, library) = (self.session.clone(), self.library.clone());
        let overlays = self.overlays.clone();
        cx.spawn(async move |_, cx| match chosen.await {
            Ok(Ok(Some(paths))) => {
                if let Some(path) = paths.into_iter().next() {
                    if folder {
                        library.update(cx, |library, cx| library.open_folder(path, cx));
                    } else {
                        session.update(cx, |session, cx| session.open_file(path, cx));
                    }
                }
            }
            Ok(Err(error)) => overlays.update(cx, |overlays, cx| {
                let text = format!("The file dialog failed: {error:#}");
                overlays.toast(ToastKind::Error, text, cx);
            }),
            Ok(Ok(None)) | Err(_) => {}
        })
        .detach();
    }

    /// Open the photo after or before the current one in the folder, or show the one after or
    /// before the candidate while two photos are compared.
    fn open_adjacent(&mut self, forward: bool, cx: &mut Context<Self>) {
        if self.session.read(cx).candidate().is_some() {
            return self.step_candidate(forward, cx);
        }
        let current = self.session.read(cx).document().map(|d| d.photo_id());
        if let Some(photo) = self.library.read(cx).adjacent(current.as_ref(), forward) {
            self.session
                .update(cx, |session, cx| session.open_photo(photo, cx));
        }
    }

    /// Create a **Virtual copy** of the selected or open photo, refresh the library, and select it.
    fn create_virtual_copy(&mut self, cx: &mut Context<Self>) {
        let source = self
            .library
            .read(cx)
            .selected_photos()
            .into_iter()
            .next()
            .or_else(|| self.session.read(cx).document().map(|d| d.photo_id()));
        let Some(source) = source else {
            return self.toast_failure(Err("Select or open a photo first.".to_owned()), cx);
        };
        let copy = match self.session.read(cx).create_copy(&source) {
            Ok(copy) => copy,
            Err(error) => return self.toast_failure(Err(error), cx),
        };
        self.library.update(cx, |library, cx| {
            library.refresh(cx);
            library.select_only(&copy, cx);
        });
        if self.view == MainView::Editor {
            self.session
                .update(cx, |session, cx| session.open_photo(copy.clone(), cx));
        }
        let label = copy.copy_label().unwrap_or_default();
        self.overlays.update(cx, |overlays, cx| {
            overlays.toast(ToastKind::Success, format!("Created {label}."), cx);
        });
    }

    /// Ask before deleting the selected or open **Virtual copy**; the RAW file stays.
    fn delete_virtual_copy(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let target = self
            .library
            .read(cx)
            .selected_photos()
            .into_iter()
            .find(rohditor_sidecar::PhotoId::is_copy)
            .or_else(|| {
                self.session
                    .read(cx)
                    .document()
                    .map(|d| d.photo_id())
                    .filter(rohditor_sidecar::PhotoId::is_copy)
            });
        let Some(target) = target else {
            return self.toast_failure(
                Err("Select or open a virtual copy to delete it.".to_owned()),
                cx,
            );
        };
        // The open photo need not be in the folder shown, so say which file the copy belongs to.
        let label = format!(
            "{}, {}",
            file_name(target.path()),
            target.copy_label().unwrap_or_default()
        );
        let (session, library, overlays) = (
            self.session.clone(),
            self.library.clone(),
            self.overlays.clone(),
        );
        let question = cx.new(|cx| {
            crate::ui::confirm::Confirm::new(
                format!("Delete {label}?"),
                "The virtual copy and its edits are removed. The RAW file stays.",
                "Delete",
                move |_, cx| {
                    let deleted =
                        session.update(cx, |session, cx| session.delete_copy(&target, cx));
                    if let Err(error) = deleted {
                        overlays.update(cx, |overlays, cx| {
                            overlays.toast(ToastKind::Error, error, cx);
                        });
                        return;
                    }
                    library.update(cx, |library, cx| library.refresh(cx));
                    overlays.update(cx, |overlays, cx| {
                        overlays.toast(ToastKind::Success, format!("Deleted {label}."), cx);
                    });
                },
                cx,
            )
        });
        self.overlays.update(cx, |overlays, cx| {
            overlays.show_dialog(question, window, cx);
        });
    }

    /// Say why something failed, if it did.
    fn toast_failure(&self, result: Result<(), String>, cx: &mut Context<Self>) {
        if let Err(text) = result {
            self.overlays.update(cx, |overlays, cx| {
                overlays.toast(ToastKind::Error, text, cx)
            });
        }
    }

    fn toggle_filmstrip(&mut self, cx: &mut Context<Self>) {
        self.filmstrip_open = !self.filmstrip_open;
        // While the gallery is shown, it has the thumbnails.
        if self.view == MainView::Editor && self.filmstrip_open {
            self.filmstrip.update(cx, FilmstripPanel::opened);
        } else if self.view == MainView::Editor {
            self.library
                .update(cx, |library, cx| library.set_visible(None, cx));
        }
        cx.notify();
    }

    fn toggle_palette(
        &mut self,
        _: &ToggleCommandPalette,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let session = self.session.clone();
        self.overlays.update(cx, |overlays, cx| {
            if overlays.dialog::<SearchList>().is_some() {
                overlays.close(window, cx);
            } else {
                let palette = cx.new(|cx| command_palette(&session, cx));
                overlays.show_dialog(palette, window, cx);
            }
        });
    }

    /// Choose what the edit is compared with. A demosaic that the photo cannot use is refused with
    /// a toast: the menu does not offer it, but the command palette does.
    fn compare_with(&mut self, baseline: BeforeBaseline, cx: &mut Context<Self>) {
        if let BeforeBaseline::Demosaic(method) = &baseline
            && let Some(text) = self.session.read(cx).demosaic_comparison_refusal(method)
        {
            self.overlays.update(cx, |overlays, cx| {
                overlays.toast(ToastKind::Error, text, cx);
            });
            return;
        }
        self.session
            .update(cx, |session, cx| session.compare_with(baseline, cx));
    }

    /// Use and save a demosaic algorithm. Neural without a model is refused with a toast,
    /// as the settings dialog does not offer it then.
    fn set_demosaic(&mut self, algorithm: DemosaicAlgorithm, cx: &mut Context<Self>) {
        if algorithm == DemosaicAlgorithm::Neural
            && let Some(text) = self.session.read(cx).neural_refusal()
        {
            self.overlays.update(cx, |overlays, cx| {
                overlays.toast(ToastKind::Error, text, cx);
            });
            return;
        }
        self.session.update(cx, |session, cx| {
            session.change_settings(|settings| settings.set_demosaic(algorithm), cx);
        });
    }

    /// Ask how to export the photos selected, or else the open photo, once it can be exported.
    fn open_export(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.library.read(cx).selected_count() > 1 {
            return self.open_export_selection(window, cx);
        }
        if !self.session.read(cx).export_ready() {
            return;
        }
        // Exporting applies the crop being drawn.
        self.session
            .update(cx, |session, cx| session.apply_tool(cx));
        let session = self.session.clone();
        self.overlays.update(cx, |overlays, cx| {
            let options = session.read(cx).export_options().clone();
            let dialog = cx.new(|cx| ExportDialog::new(session, options, cx));
            overlays.show_dialog(dialog, window, cx);
        });
    }

    fn open_export_selection(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let photos = self.library.read(cx).selected_photos();
        self.open_batch_export(photos, window, cx);
    }

    /// Ask how to export `photos`, and then export them in the background.
    fn open_batch_export(
        &mut self,
        photos: Vec<rohditor_sidecar::PhotoId>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let problem = if photos.is_empty() {
            Some("No photos are selected.")
        } else if self.session.read(cx).batch().is_some() {
            Some(EXPORT_RUNNING)
        } else {
            None
        };
        if let Some(problem) = problem {
            self.overlays.update(cx, |overlays, cx| {
                overlays.toast(ToastKind::Error, problem.to_owned(), cx);
            });
            return;
        }
        let session = self.session.clone();
        self.overlays.update(cx, |overlays, cx| {
            let (options, naming) = {
                let session = session.read(cx);
                (
                    session.export_options().clone(),
                    session.batch_naming().clone(),
                )
            };
            let dialog =
                cx.new(|cx| ExportDialog::for_batch(session, options, &naming, photos, cx));
            overlays.show_dialog(dialog, window, cx);
        });
    }

    /// Tell what a batch did, or why it did not start.
    fn batch_ended(&mut self, ended: &BatchEnded, window: &mut Window, cx: &mut Context<Self>) {
        let BatchEnded { result, published } = ended;
        self.overlays.update(cx, |overlays, cx| match result {
            Ok(summary) => {
                if let Some(album) = published
                    && summary.total == 0
                {
                    let (kind, text) = batch_status::nothing_published(album, summary.cancelled);
                    return overlays.toast(kind, text, cx);
                }
                let (summary, published) = (summary.clone(), published.clone());
                let dialog = cx.new(|cx| BatchSummaryDialog::new(summary, published, cx));
                overlays.show_dialog(dialog, window, cx);
            }
            Err(error) => {
                let text = format!("The export could not start: {error}");
                overlays.toast(ToastKind::Error, text, cx);
            }
        });
    }

    fn open_settings(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let session = self.session.clone();
        let library = self.library.clone();
        self.overlays.update(cx, |overlays, cx| {
            let dialog = cx.new(|cx| SettingsDialog::new(session, library, cx));
            overlays.show_dialog(dialog, window, cx);
        });
    }

    fn search_library(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.show_gallery(cx);
        self.gallery
            .update(cx, |gallery, cx| gallery.focus_search(window, cx));
    }

    /// Whether nothing would be lost by quitting now. Asks the user otherwise.
    fn may_quit(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        // The window may go without the field being typed in losing the focus.
        self.develop.update(cx, DevelopPanel::save_metadata);
        let session = self.session.read(cx);
        if session.plugin_settings_save_deferred() {
            self.overlays.update(cx, |overlays, cx| {
                overlays.toast(
                    ToastKind::Error,
                    "Wait for the plugin operation to finish before quitting.",
                    cx,
                );
            });
            return false;
        }
        let exporting = session.batch().is_some()
            || session
                .document()
                .is_some_and(|document| document.export_status.is_some());
        let merging = session.merge().is_some();
        let applying_preset = session.preset_batch().is_some();
        let question = if exporting {
            Some((
                "Quit while exporting?",
                "The export is not finished and would be lost.",
            ))
        } else if merging {
            Some((
                "Quit while merging?",
                "The merge is not finished and would be lost.",
            ))
        } else if applying_preset {
            Some((
                "Quit while applying a preset?",
                "The photos it has not reached yet would not get it.",
            ))
        } else {
            None
        };
        if let Some((title, text)) = question {
            self.overlays.update(cx, |overlays, cx| {
                let question =
                    cx.new(|cx| Confirm::new(title, text, "Quit Anyway", |_, cx| cx.quit(), cx));
                overlays.show_dialog(question, window, cx);
            });
        }
        question.is_none()
    }
}

impl Render for Workspace {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = theme();
        let root = div()
            .id("workspace")
            .role(Role::Application)
            .aria_label("Rohditor")
            .when(!self.overlays.read(cx).is_open(), |root| {
                let mut context = KeyContext::new_with_defaults(cx.platform_info().os);
                context.add(WORKSPACE_CONTEXT);
                // No button or other control has the focus.
                if self.focus.is_focused(window) {
                    context.add(match self.view {
                        MainView::Editor => PHOTO_CONTEXT,
                        MainView::Gallery => GALLERY_CONTEXT,
                    });
                }
                let masks = self.session.read(cx).masks();
                if masks.is_some_and(MaskToolSession::is_painting) {
                    context.add(PAINTING_CONTEXT);
                }
                match self.session.read(cx).tool().kind() {
                    ToolKind::Crop => context.add(CROPPING_CONTEXT),
                    ToolKind::Retouch => context.add(RETOUCHING_CONTEXT),
                    ToolKind::Edit | ToolKind::Masks => {}
                }
                if self.view == MainView::Gallery || self.session.read(cx).candidate().is_some() {
                    context.add(COMPARE_CONTEXT);
                }
                root.key_context(context)
            })
            .track_focus(&self.focus)
            .capture_key_up(cx.listener(|this, event, _, cx| this.release_peek_key(event, cx)))
            .relative()
            .size_full()
            .flex()
            .flex_col()
            .bg(theme.editor)
            .text_size(UI_FONT_SIZE)
            .text_color(theme.text)
            .when(self.agent_width.is_dragging(), |root| {
                root.cursor(CursorStyle::ResizeLeftRight)
            })
            .on_mouse_move(cx.listener(|this, event, window, cx| {
                this.drag_agent_width(event, window, cx);
            }))
            .on_mouse_up(
                MouseButton::Left,
                cx.listener(|this, _, _, cx| {
                    this.end_agent_resize(cx);
                }),
            )
            .on_mouse_up_out(
                MouseButton::Left,
                cx.listener(|this, _, _, cx| {
                    this.end_agent_resize(cx);
                }),
            );
        let gallery = self.view == MainView::Gallery;
        let root = self.with_actions(root, cx);
        let root = self.with_marking_actions(root, cx);
        let root = self.with_retouch_actions(root, cx);
        self.with_mask_actions(root, cx)
            .child(self.title_bar(window, cx))
            .child(
                div()
                    .flex()
                    .flex_1()
                    .min_h_0()
                    .when(self.files_open, |body| body.child(self.left_dock()))
                    .when(self.agent_open, |body| body.child(self.agent_dock(cx)))
                    .when(gallery, |body| body.child(self.gallery.clone()))
                    .when(!gallery, |body| {
                        body.child(
                            div()
                                .flex()
                                .flex_col()
                                .flex_1()
                                .min_w_0()
                                .children(self.tabs(cx))
                                .children(self.version_notice(cx))
                                .child(self.viewport.clone())
                                .when(self.filmstrip_open, |center| {
                                    center.child(
                                        self.filmstrip.clone().cached(
                                            StyleRefinement::default()
                                                .flex_none()
                                                .w_full()
                                                .h(FILMSTRIP_HEIGHT),
                                        ),
                                    )
                                }),
                        )
                    })
                    .when(self.develop_open && !gallery, |body| {
                        body.child(self.tool_dock(cx))
                    }),
            )
            .child(self.status_bar(window, cx))
            .child(self.overlays.clone())
            .children(window_controls::resize_edges(window))
    }
}

#[cfg(test)]
impl Workspace {
    pub fn viewport(&self) -> &Entity<Viewport> {
        &self.viewport
    }

    pub fn overlays(&self) -> &Entity<Overlays> {
        &self.overlays
    }

    pub fn agent_panel(&self) -> &Entity<AgentPanel> {
        &self.agent_panel
    }

    pub fn panel_renders(&self, cx: &App) -> (usize, usize) {
        (self.files.read(cx).renders, self.develop.read(cx).renders)
    }
}
