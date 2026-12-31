//! The dialog that links an album to a folder, and that changes the link later.

use std::path::Path;

use gpui::{
    App, Context, DismissEvent, Div, Entity, EventEmitter, FocusHandle, Focusable, IntoElement,
    Render, Role, SharedString, Window, div, prelude::*, px,
};
use rohditor_core::PhotoNameInfo;
use rohditor_engine::albums::Album;
use rohditor_engine::batch_export::{BatchNaming, photo_info_for};
use rohditor_engine::publish::{PublishTarget, photo_exists};
use rohditor_raw::RawlerDecoder;

use super::EXPORT_RUNNING;
use crate::actions::ExportPhotos;
use crate::panels::albums::AlbumCommands;
use crate::panels::export::{choose_folder, naming_tokens, row, text_field};
use crate::theme::{SMALL_FONT_SIZE, theme};
use crate::ui::button::button;
use crate::ui::choice::choice;
use crate::ui::keys::{Cancel, Confirm};
use crate::ui::test_id::TestId as _;
use crate::ui::text_input::{Changed, TextInput};

/// The file name to start with: a published file replaces no other, so it needs no addition.
const DEFAULT_TEMPLATE: &str = "{name}";

pub struct PublishDialog {
    commands: AlbumCommands,
    album: Album,
    focus: FocusHandle,
    folder: Entity<TextInput>,
    template: Entity<TextInput>,
    /// The chosen export preset, by name.
    preset: Option<String>,
    /// The first photo, which the example name is made from.
    first: PhotoNameInfo,
    /// Photos that are not there, once they are looked for.
    missing: usize,
    error: Option<String>,
}

impl EventEmitter<DismissEvent> for PublishDialog {}

impl Focusable for PublishDialog {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

impl PublishDialog {
    pub fn new(commands: AlbumCommands, album: Album, cx: &mut Context<Self>) -> Self {
        let session = commands.session.read(cx);
        let presets = session.export_presets();
        let (folder, template, preset) = match album.publish_target() {
            Some(target) => (
                Some(target.folder().to_path_buf()),
                target.template().to_owned(),
                Some(target.preset().to_owned()),
            ),
            None => (
                (session.settings().publish_folder())
                    .map(|main| PublishTarget::proposed_folder(main, album.name())),
                DEFAULT_TEMPLATE.to_owned(),
                presets.first().map(|preset| preset.name().to_owned()),
            ),
        };
        // The preset may have been deleted.
        let preset = preset.filter(|name| presets.iter().any(|preset| preset.name() == name));
        let folder = folder.map_or_else(String::new, |folder| folder.display().to_string());
        let mut field = |label: &'static str, placeholder: &'static str, text: String| {
            let input = cx.new(|cx| TextInput::new(label, placeholder, text, cx));
            cx.subscribe(&input, |this: &mut Self, _, _: &Changed, cx| {
                this.error = None;
                cx.notify();
            })
            .detach();
            input
        };
        let dialog = Self {
            folder: field("Folder", "Choose a folder", folder),
            template: field("File name", "File name", template),
            commands,
            focus: cx.focus_handle(),
            preset,
            first: PhotoNameInfo::default(),
            missing: 0,
            error: None,
            album,
        };
        dialog.look_at_photos(cx);
        dialog
    }

    /// Read the date and camera of the first photo, for the example, and count the photos that
    /// are missing. Both can be slow, on a network drive for example.
    fn look_at_photos(&self, cx: &mut Context<Self>) {
        let photos = self.album.photos().to_vec();
        let looked = cx.background_spawn(async move {
            let first = (photos.first())
                .map(|photo| photo_info_for(&RawlerDecoder::default(), photo))
                .unwrap_or_default();
            let missing = photos.iter().filter(|photo| !photo_exists(photo)).count();
            (first, missing)
        });
        cx.spawn(async move |this, cx| {
            let (first, missing) = looked.await;
            // The dialog may have been closed meanwhile.
            let _ = this.update(cx, |dialog, cx| {
                dialog.first = first;
                dialog.missing = missing;
                cx.notify();
            });
        })
        .detach();
    }

    /// The link that the dialog shows, or what is wrong with it.
    fn target(&self, cx: &App) -> Result<PublishTarget, String> {
        let folder = self.folder.read(cx).text().trim();
        if folder.is_empty() {
            return Err("Choose a folder.".to_owned());
        }
        let preset = (self.preset.as_deref()).ok_or("Choose an export preset.")?;
        let template = self.template.read(cx).text();
        match self.album.publish_target() {
            Some(target) => target.with_settings(Path::new(folder), preset, template),
            None => PublishTarget::new(Path::new(folder), preset, template),
        }
        .map_err(|error| format!("{error}."))
    }

    /// The name of the first photo's file, or what is wrong with the template. Empty until a
    /// preset is chosen, which gives the ending.
    fn example(&self, cx: &App) -> Result<String, String> {
        let session = self.commands.session.read(cx);
        let Some(preset) = (session.export_presets().iter())
            .find(|preset| Some(preset.name()) == self.preset.as_deref())
        else {
            return Ok(String::new());
        };
        let extension = preset.choices().options.extension();
        let naming = BatchNaming {
            template: self.template.read(cx).text().to_owned(),
            ..BatchNaming::default()
        };
        (naming.example(&self.first, &extension)).map_err(|error| error.to_string())
    }

    /// Store `target` as the album's link. Stays open with the error if that fails.
    fn link(
        &mut self,
        target: Result<Option<PublishTarget>, String>,
        cx: &mut Context<Self>,
    ) -> bool {
        let linked = target.and_then(|target| {
            (self.commands.library)
                .update(cx, |library, cx| {
                    library.set_publish_target(self.album.name(), target, cx)
                })
                .map_err(|error| error.to_string())
        });
        self.error = linked.err();
        if self.error.is_none() {
            cx.emit(DismissEvent);
        }
        cx.notify();
        self.error.is_none()
    }

    /// Keep the settings and publish: what is new or changed, or all photos `again`.
    fn publish(&mut self, again: bool, cx: &mut Context<Self>) {
        // A batch may have been started by an agent or finished opening while the dialog is open.
        if self.commands.session.read(cx).batch().is_some() {
            self.error = Some(EXPORT_RUNNING.to_owned());
            return cx.notify();
        }
        let target = self.target(cx).map(Some);
        if !self.link(target, cx) {
            return;
        }
        let library = self.commands.library.read(cx);
        if let Some(album) = library.album(self.album.name()).cloned() {
            self.commands
                .session
                .update(cx, |session, cx| session.publish_album(album, again, cx));
        }
    }

    fn is_linked(&self) -> bool {
        self.album.publish_target().is_some()
    }

    fn accept(&mut self, cx: &mut Context<Self>) {
        if self.is_linked() {
            let target = self.target(cx).map(Some);
            self.link(target, cx);
        } else {
            self.publish(false, cx);
        }
    }

    /// The saved export presets to choose from, or where to save the first one.
    fn presets(&self, cx: &mut Context<Self>) -> Div {
        let names: Vec<_> = (self.commands.session.read(cx).export_presets().iter())
            .enumerate()
            .map(|(index, preset)| (Some(index), preset.name().to_owned()))
            .collect();
        if names.is_empty() {
            let photos = self.album.photos().to_vec();
            return div()
                .flex()
                .flex_col()
                .items_start()
                .gap_2()
                .child(hint(
                    "None saved yet. Save one at the top of the export dialog.",
                ))
                .child(button(
                    "open-export",
                    "Open Export Dialog…",
                    cx.listener(move |_, _, window, cx| {
                        cx.emit(DismissEvent);
                        let export = ExportPhotos(photos.clone());
                        window.defer(cx, move |window, cx| {
                            window.dispatch_action(Box::new(export), cx);
                        });
                    }),
                ));
        }
        let current = (names.iter())
            .find(|(_, name)| Some(name) == self.preset.as_ref())
            .and_then(|(index, _)| *index);
        let dialog = cx.entity();
        let options = names.clone();
        div().child(choice(
            "publish-preset",
            "Export preset",
            &names,
            current,
            move |index, _, cx| {
                let chosen = index.and_then(|index| Some(options.get(index)?.1.clone()));
                dialog.update(cx, |dialog, cx| {
                    dialog.preset = chosen;
                    dialog.error = None;
                    cx.notify();
                });
            },
        ))
    }

    /// How many photos will be exported, or what a change of the link does.
    fn note(&self) -> SharedString {
        if self.is_linked() {
            return "In another folder, all photos are exported again. Published files are never \
                    deleted. If you remove the link and publish to the same folder later, the \
                    photos are exported as new copies."
                .into();
        }
        let exported = self.album.photos().len().saturating_sub(self.missing);
        let noun = if exported == 1 { "photo" } else { "photos" };
        let mut text = format!("{exported} {noun} will be exported.");
        if self.missing > 0 {
            text.push_str(&format!(" {} missing.", self.missing));
        }
        text.into()
    }

    fn buttons(&self, cx: &mut Context<Self>) -> Div {
        let linked = self.is_linked();
        let change = linked.then(|| {
            div()
                .flex()
                .gap_2()
                .child(button(
                    "remove-link",
                    "Remove Link",
                    cx.listener(|this, _, _, cx| {
                        this.link(Ok(None), cx);
                    }),
                ))
                .child(button(
                    "publish-again",
                    "Publish All Again",
                    cx.listener(|this, _, _, cx| this.publish(true, cx)),
                ))
        });
        div()
            .flex()
            .gap_2()
            .children(change)
            .child(div().flex_1())
            .child(button(
                "cancel",
                "Cancel",
                cx.listener(|_, _, _, cx| cx.emit(DismissEvent)),
            ))
            .child(button(
                "accept",
                if linked { "Save" } else { "Publish" },
                cx.listener(|this, _, _, cx| this.accept(cx)),
            ))
    }
}

fn hint(text: impl Into<SharedString>) -> Div {
    div()
        .text_size(SMALL_FONT_SIZE)
        .text_color(theme().faint)
        .child(text.into())
}

impl Render for PublishDialog {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = theme();
        let name = self.album.name();
        let title = if self.is_linked() {
            format!("Publish settings of \"{name}\"")
        } else {
            format!("Publish \"{name}\"")
        };
        let folder_input = self.folder.clone();
        let folder = div()
            .flex()
            .items_center()
            .gap_2()
            .child(text_field(&self.folder, "publish-folder"))
            .child(button("choose-folder", "Choose…", move |_, _, cx| {
                choose_folder(folder_input.clone(), cx);
            }));
        let example = match self.example(cx) {
            Ok(name) => div().text_color(theme.muted).child(name),
            Err(error) => div().text_color(theme.error).child(error),
        };
        div()
            .id("publish-dialog")
            .role(Role::Dialog)
            .aria_label("Publish album")
            .test_id("publish-dialog")
            .track_focus(&self.focus)
            .on_action(cx.listener(|this, _: &Confirm, _, cx| this.accept(cx)))
            .on_action(cx.listener(|_, _: &Cancel, _, cx| cx.emit(DismissEvent)))
            .w(px(460.0))
            .flex()
            .flex_col()
            .gap_3()
            .p_4()
            .rounded(px(8.0))
            .border_1()
            .border_color(theme.border)
            .bg(theme.elevated)
            .shadow_lg()
            .child(title)
            .child(row("Folder", folder))
            .child(row("Export preset", self.presets(cx)))
            .child(row(
                "File name",
                text_field(&self.template, "publish-template"),
            ))
            .child(row("", naming_tokens()))
            .child(row("Example", example.test_id("publish-example")))
            .child(hint(self.note()).test_id("publish-note"))
            .children(self.error.clone().map(|error| {
                div()
                    .test_id("publish-error")
                    .relative()
                    .text_size(SMALL_FONT_SIZE)
                    .text_color(theme.error)
                    .child(error)
            }))
            .child(self.buttons(cx))
    }
}
