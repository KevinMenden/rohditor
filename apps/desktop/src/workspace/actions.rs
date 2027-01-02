//! What the workspace does for each action.

use gpui::{Context, Div, Stateful, prelude::*};

use rohditor_engine::tools::{CropToolSession, LineTool, Picker, ToneTarget, ToolKind};
use rohditor_image::Orientation;

use super::Workspace;
use super::left_dock::LeftTab;
use super::views::MainView;
use crate::actions::{
    ActualPixels, AddToAlbum, ApplyPreset, ApplyPresetToSelection, ApplyTool, AutoNoiseReduction,
    AutoTone, AutoWhiteBalance, CancelTool, ChooseLens, CloseFile, ComparePhotos, CompareWith,
    CopySettings, CreateVirtualCopy, CropTool, DeleteVirtualCopy, EditTool, Export, ExportPhotos,
    ExportSelection, FlipCrop, FlipHorizontal, FlipVertical, FocusAdjustments, FocusPhoto,
    ImportCameraProfile, ImportLightroomPresets, ImportLuts, KeystoneGuides, LockCrop, MergePhotos,
    MoveCursor, NewAgentThread, NewAlbum, NewSnapshot, NextPhoto, OpenFile, OpenFolder,
    OpenSettings, PasteSettings, PickMixerColor, PickWhiteBalance, PreviousPhoto, PublishAlbum,
    Quit, RebuildIndex, Redo, RefreshFolders, RemoveFromAlbum, RemoveLut, RescanIndex,
    ResetAdjustments, ResetCrop, ResetSection, RotateLeft, RotateRight, Save, SavePreset,
    SearchAdjustments, SearchLibrary, SelectAllPhotos, SetColorTheme, SetCropAspect, SetDemosaic,
    SetHdrHeadroom, SetHighlightMethod, SetLensProfile, SetRendering, SetWhiteBalance, ShowAlbums,
    ShowEditor, ShowFiles, ShowGallery, SortPhotos, StraightenLine, SwitchComparedPhoto,
    SyncSettings, TargetTone, TargetToneSliders, ToggleAgentPanel, ToggleBlackAndWhite,
    ToggleClipping, ToggleComparison, ToggleDevelop, ToggleDiagnostics, ToggleFiles,
    ToggleFilmstrip, ToggleHdrHeadroom, ToggleLinkedZoom, Undo, UseComparedDemosaic,
    WriteSmartPreviews, WriteSmartPreviewsOf, ZoomToFit,
};
use crate::library::Library;
use crate::panels::controls::FocusControls as _;
use crate::session::Session;
use crate::ui::keys::{FocusNext, FocusPrevious};
use crate::viewport::Viewport;

/// Handlers that only call the session.
macro_rules! on_session {
    ($root:expr, $cx:expr, $($action:ident => $call:expr),* $(,)?) => {
        $root$(.on_action($cx.listener(|this, _: &$action, _, cx| {
            let call: fn(&mut Session, &mut Context<Session>) = $call;
            this.session.update(cx, call);
        })))*
    };
}

impl Workspace {
    /// Attach the handler of every action the workspace performs.
    pub(super) fn with_actions(
        &self,
        root: Stateful<Div>,
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        let root = Self::library_actions(root, cx);
        let root = Self::photo_actions(root, cx);
        let root = Self::develop_actions(root, cx);
        let root = Self::tool_actions(root, cx);
        let root = Self::view_actions(root, cx);
        Self::app_actions(root, cx)
    }

    /// Opening, finding, sorting and collecting photos.
    fn library_actions(root: Stateful<Div>, cx: &mut Context<Self>) -> Stateful<Div> {
        root.on_action(cx.listener(|this, _: &OpenFile, _, cx| this.prompt(false, cx)))
            .on_action(cx.listener(|this, _: &OpenFolder, _, cx| this.prompt(true, cx)))
            .on_action(cx.listener(|this, _: &RefreshFolders, _, cx| {
                this.library.update(cx, Library::refresh);
            }))
            .on_action(cx.listener(|this, _: &SearchLibrary, window, cx| {
                this.search_library(window, cx);
            }))
            .on_action(cx.listener(|this, _: &RescanIndex, _, cx| {
                this.library.update(cx, Library::rescan_index);
            }))
            .on_action(cx.listener(|this, _: &RebuildIndex, _, cx| {
                this.library.update(cx, Library::rebuild_index);
            }))
            .on_action(cx.listener(|this, _: &WriteSmartPreviews, _, cx| {
                this.write_smart_previews(None, cx);
            }))
            .on_action(cx.listener(|this, action: &WriteSmartPreviewsOf, _, cx| {
                this.write_smart_previews(Some(action.0.clone()), cx);
            }))
            .on_action(cx.listener(|this, _: &NextPhoto, _, cx| this.open_adjacent(true, cx)))
            .on_action(cx.listener(|this, _: &PreviousPhoto, _, cx| this.open_adjacent(false, cx)))
            .on_action(cx.listener(|this, _: &SelectAllPhotos, _, cx| {
                this.library.update(cx, Library::select_all);
            }))
            .on_action(cx.listener(|this, action: &SortPhotos, _, cx| {
                this.library
                    .update(cx, |library, cx| library.set_sort(action.0, cx));
            }))
            .on_action(cx.listener(|this, action: &MoveCursor, _, cx| {
                let step = action.0;
                this.gallery
                    .update(cx, |gallery, cx| gallery.move_cursor(step, cx));
            }))
            .on_action(cx.listener(|this, _: &NewAlbum, window, cx| {
                this.show_left(LeftTab::Albums, cx);
                this.album_commands.create(Vec::new(), window, cx);
            }))
            .on_action(cx.listener(|this, _: &AddToAlbum, window, cx| {
                this.album_commands.add_selected(window, cx);
            }))
            .on_action(cx.listener(|this, _: &RemoveFromAlbum, _, cx| {
                this.album_commands.remove_selected(cx);
            }))
            .on_action(cx.listener(|this, _: &PublishAlbum, window, cx| {
                this.album_commands.publish_shown(window, cx);
            }))
    }

    /// What is done with whole photos: saving, exporting, copies and their settings.
    fn photo_actions(root: Stateful<Div>, cx: &mut Context<Self>) -> Stateful<Div> {
        let root = on_session!(root, cx,
            CloseFile => |session, cx| session.close_active_tab(cx),
            Save => |session, cx| { session.save_now(); session.tick(cx); },
            Undo => |session, cx| session.undo(cx),
            Redo => |session, cx| session.redo(cx),
            RotateLeft => |session, cx| session.reorient(Orientation::Rotate270, cx),
            RotateRight => |session, cx| session.reorient(Orientation::Rotate90, cx),
            FlipHorizontal => |session, cx| session.reorient(Orientation::HorizontalFlip, cx),
            FlipVertical => |session, cx| session.reorient(Orientation::VerticalFlip, cx),
        );
        root.on_action(cx.listener(|this, _: &Export, window, cx| this.open_export(window, cx)))
            .on_action(cx.listener(|this, _: &ExportSelection, window, cx| {
                this.open_export_selection(window, cx);
            }))
            .on_action(cx.listener(|this, action: &ExportPhotos, window, cx| {
                this.open_batch_export(action.0.clone(), window, cx);
            }))
            .on_action(cx.listener(|this, _: &CreateVirtualCopy, _, cx| {
                this.create_virtual_copy(cx);
            }))
            .on_action(cx.listener(|this, _: &DeleteVirtualCopy, window, cx| {
                this.delete_virtual_copy(window, cx);
            }))
            .on_action(cx.listener(|this, _: &MergePhotos, window, cx| this.open_merge(window, cx)))
            .on_action(cx.listener(|this, _: &CopySettings, window, cx| this.open_copy(window, cx)))
            .on_action(cx.listener(|this, _: &PasteSettings, _, cx| this.paste_copied(cx)))
            .on_action(cx.listener(|this, _: &SyncSettings, window, cx| this.open_sync(window, cx)))
    }

    /// The adjustments of the develop panel.
    fn develop_actions(root: Stateful<Div>, cx: &mut Context<Self>) -> Stateful<Div> {
        let root = on_session!(root, cx,
            ResetAdjustments => |session, cx| session.reset(cx),
            AutoTone => |session, cx| session.auto_tone(cx),
            AutoWhiteBalance => |session, cx| session.auto_white_balance(cx),
            PickWhiteBalance => |session, cx| session.toggle_picker(Picker::WhiteBalance, cx),
            PickMixerColor => |session, cx| session.toggle_picker(Picker::ColorMixer, cx),
            TargetTone => |session, cx| {
                session.toggle_picker(Picker::ToneTarget(ToneTarget::Curve), cx);
            },
            TargetToneSliders => |session, cx| {
                session.toggle_picker(Picker::ToneTarget(ToneTarget::Sliders), cx);
            },
            ImportCameraProfile => |session, cx| session.prompt_camera_profile(cx),
            ImportLuts => |session, cx| session.prompt_luts(cx),
            ImportLightroomPresets => |session, cx| session.prompt_lightroom_presets(cx),
        );
        root.on_action(cx.listener(|this, action: &ResetSection, window, cx| {
            this.develop
                .update(cx, |panel, cx| panel.reset_section(action.0, window, cx));
        }))
        .on_action(cx.listener(|this, _: &AutoNoiseReduction, _, cx| {
            this.develop.update(cx, |panel, cx| {
                panel.choose(Session::auto_noise_reduction, cx);
            });
        }))
        .on_action(cx.listener(|this, action: &SetDemosaic, _, cx| {
            this.set_demosaic(action.0, cx);
        }))
        .on_action(cx.listener(|this, action: &SetHighlightMethod, _, cx| {
            this.develop.update(cx, |panel, cx| {
                panel.choose(|session, cx| session.set_highlight_method(action.0, cx), cx);
            });
        }))
        .on_action(cx.listener(|this, action: &SetWhiteBalance, _, cx| {
            this.develop.update(cx, |panel, cx| {
                panel.choose(|session, cx| session.set_white_balance(action.0, cx), cx);
            });
        }))
        .on_action(cx.listener(|this, action: &SetLensProfile, _, cx| {
            this.develop.update(cx, |panel, cx| {
                panel.choose(
                    |session, cx| session.set_lens_profile(action.0.clone(), cx),
                    cx,
                );
            });
        }))
        .on_action(cx.listener(|this, _: &ApplyPreset, window, cx| {
            this.develop
                .update(cx, |panel, cx| panel.choose_preset(window, cx));
        }))
        .on_action(cx.listener(|this, _: &ApplyPresetToSelection, window, cx| {
            this.choose_preset_for_selection(window, cx);
        }))
        .on_action(cx.listener(|this, _: &SavePreset, window, cx| {
            this.develop
                .update(cx, |panel, cx| panel.save_preset(window, cx));
        }))
        .on_action(cx.listener(|this, _: &NewSnapshot, window, cx| {
            this.develop
                .update(cx, |panel, cx| panel.new_snapshot(window, cx));
        }))
        .on_action(cx.listener(|this, _: &RemoveLut, window, cx| {
            this.develop
                .update(cx, |panel, cx| panel.choose_lut_to_remove(window, cx));
        }))
        .on_action(cx.listener(|this, _: &ChooseLens, window, cx| {
            this.develop
                .update(cx, |panel, cx| panel.choose_lens(window, cx));
        }))
        .on_action(cx.listener(|this, _: &ToggleBlackAndWhite, _, cx| {
            // The gallery keeps a photo open that its cursor need not be on.
            if this.view != MainView::Editor {
                return;
            }
            this.develop.update(cx, |panel, cx| {
                panel.choose(Session::toggle_black_and_white, cx);
            });
        }))
        .on_action(cx.listener(|this, action: &SetRendering, _, cx| {
            this.develop.update(cx, |panel, cx| {
                panel.choose(|session, cx| session.set_rendering(action.0, cx), cx);
            });
        }))
        .on_action(cx.listener(|this, _: &SearchAdjustments, window, cx| {
            this.show_tool(ToolKind::Edit, cx);
            this.develop
                .update(cx, |panel, cx| panel.focus_search(window, cx));
        }))
        .on_action(cx.listener(|this, _: &FocusAdjustments, window, cx| {
            if this.session.read(cx).masks().is_some() {
                this.show_tool(ToolKind::Masks, cx);
                this.masks
                    .update(cx, |panel, cx| panel.focus_first(window, cx));
                return;
            }
            if this.session.read(cx).retouch().is_some() {
                this.show_tool(ToolKind::Retouch, cx);
                this.retouch
                    .update(cx, |panel, cx| panel.focus_first(window, cx));
                return;
            }
            this.show_tool(ToolKind::Edit, cx);
            this.develop
                .update(cx, |panel, cx| panel.focus_first(window, cx));
        }))
    }

    /// Switching tools, and the crop tool.
    fn tool_actions(root: Stateful<Div>, cx: &mut Context<Self>) -> Stateful<Div> {
        let root = on_session!(root, cx,
            LockCrop => |session, cx| session.edit_crop(|crop| crop.set_locked(!crop.locked()), cx),
            FlipCrop => |session, cx| session.edit_crop(CropToolSession::flip_ratio, cx),
            ResetCrop => |session, cx| session.edit_crop(CropToolSession::reset, cx),
            StraightenLine => |session, cx| session.toggle_line_tool(LineTool::Straighten, cx),
            KeystoneGuides => |session, cx| session.toggle_line_tool(LineTool::Guides, cx),
            ApplyTool => |session, cx| if session.drafting() { session.apply_tool(cx) },
        );
        root.on_action(cx.listener(|this, action: &SetCropAspect, _, cx| {
            this.session.update(cx, |session, cx| {
                session.edit_crop(|crop| crop.set_aspect(action.0), cx);
            });
        }))
        .on_action(cx.listener(|this, _: &EditTool, _, cx| {
            this.show_editor(cx);
            this.show_tool(ToolKind::Edit, cx);
        }))
        .on_action(cx.listener(|this, _: &CropTool, _, cx| this.toggle_tool(ToolKind::Crop, cx)))
        .on_action(cx.listener(|this, _: &CancelTool, _, cx| {
            let ended = this.session.update(cx, |session, cx| {
                session.cancel_mask_creation(cx) || session.deselect_spot(cx)
            });
            if ended {
                return;
            }
            if this.session.read(cx).drafting() {
                this.session.update(cx, Session::cancel_tool);
            } else {
                // The key has another meaning too.
                cx.propagate();
            }
        }))
    }

    /// What is shown: zoom, overlays, comparisons, panels and views.
    fn view_actions(root: Stateful<Div>, cx: &mut Context<Self>) -> Stateful<Div> {
        let root = on_session!(root, cx,
            ToggleClipping => |session, cx| session.toggle_clipping(cx),
            ToggleHdrHeadroom => |session, cx| session.toggle_hdr_headroom(cx),
            UseComparedDemosaic => |session, cx| session.use_compared_demosaic(cx),
        );
        root.on_action(cx.listener(|this, _: &ZoomToFit, _, cx| {
            this.viewport.update(cx, Viewport::zoom_to_fit);
        }))
        .on_action(cx.listener(|this, _: &ActualPixels, _, cx| {
            this.viewport.update(cx, Viewport::actual_pixels);
        }))
        .on_action(cx.listener(|this, action: &SetHdrHeadroom, _, cx| {
            let stops = action.0;
            this.session
                .update(cx, |session, cx| session.set_hdr_headroom_stops(stops, cx));
        }))
        .on_action(cx.listener(|this, action: &ToggleComparison, _, cx| {
            let mode = action.0;
            this.session
                .update(cx, |session, cx| session.toggle_comparison(mode, cx));
        }))
        .on_action(cx.listener(|this, action: &CompareWith, _, cx| {
            this.compare_with(action.0.clone(), cx);
        }))
        .on_action(cx.listener(|this, _: &ComparePhotos, _, cx| this.toggle_photo_pair(cx)))
        .on_action(cx.listener(|this, _: &SwitchComparedPhoto, _, cx| {
            this.switch_active_side(cx);
        }))
        .on_action(cx.listener(|this, _: &ToggleLinkedZoom, window, cx| {
            this.viewport.update(cx, |viewport, cx| {
                viewport.toggle_linked_zoom(window, cx);
            });
        }))
        .on_action(cx.listener(|this, _: &ToggleFiles, _, cx| {
            this.files_open = !this.files_open;
            cx.notify();
        }))
        .on_action(cx.listener(|this, _: &ToggleFilmstrip, _, cx| this.toggle_filmstrip(cx)))
        .on_action(cx.listener(|this, _: &ShowFiles, _, cx| this.show_left(LeftTab::Files, cx)))
        .on_action(cx.listener(|this, _: &ShowAlbums, _, cx| this.show_left(LeftTab::Albums, cx)))
        .on_action(cx.listener(|this, _: &ToggleDevelop, _, cx| {
            this.develop_open = !this.develop_open;
            cx.notify();
        }))
        .on_action(cx.listener(|this, _: &ShowGallery, _, cx| this.show_gallery(cx)))
        .on_action(cx.listener(|this, _: &ShowEditor, _, cx| this.show_editor(cx)))
    }

    /// The agent, settings, focus and the app itself.
    fn app_actions(root: Stateful<Div>, cx: &mut Context<Self>) -> Stateful<Div> {
        root.on_action(cx.listener(|this, _: &ToggleAgentPanel, window, cx| {
            this.toggle_agent(window, cx);
        }))
        .on_action(cx.listener(|this, _: &NewAgentThread, window, cx| {
            this.new_agent_thread(window, cx);
        }))
        .on_action(cx.listener(|this, _: &OpenSettings, window, cx| {
            this.open_settings(window, cx);
        }))
        .on_action(cx.listener(|this, action: &SetColorTheme, _, cx| {
            this.session.update(cx, |session, cx| {
                session.change_settings(|settings| settings.set_color_theme(action.0), cx);
            });
        }))
        .on_action(cx.listener(|this, _: &ToggleDiagnostics, _, cx| {
            this.toggle_diagnostics(cx);
        }))
        .on_action(cx.listener(Self::toggle_palette))
        .on_action(cx.listener(|this, _: &FocusPhoto, window, cx| {
            this.session.update(cx, Session::stop_picking);
            this.focus.focus(window, cx);
        }))
        .on_action(cx.listener(|this, _: &Quit, window, cx| {
            if this.may_quit(window, cx) {
                cx.quit();
            }
        }))
        .on_action(cx.listener(|_, _: &FocusNext, window, cx| window.focus_next(cx)))
        .on_action(cx.listener(|_, _: &FocusPrevious, window, cx| window.focus_prev(cx)))
    }
}
