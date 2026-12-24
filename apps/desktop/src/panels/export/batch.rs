//! The part of the export dialog that only a batch has: where the files go and what they are
//! called.

use std::path::{Path, PathBuf};

use gpui::{App, AppContext, Context, Entity, IntoElement, PathPromptOptions, div, prelude::*, px};
use rohditor_core::{CollisionPolicy, PhotoNameInfo};
use rohditor_engine::batch_export::BatchNaming;
use rohditor_engine::export_options::ExportOptions;
use rohditor_raw::RawlerDecoder;

use super::{ExportDialog, row};
use crate::session::Session;
use crate::theme::{RADIUS, SMALL_FONT_SIZE, theme};
use crate::ui::button::button;
use crate::ui::choice::choice;
use crate::ui::test_id::TestId as _;
use crate::ui::text_input::{Changed, TextInput};

const COLLISIONS: [(CollisionPolicy, &str); 3] = [
    (CollisionPolicy::Skip, "Skip"),
    (CollisionPolicy::AutoRename, "Rename"),
    (CollisionPolicy::Overwrite, "Replace"),
];

/// The photos (or **Virtual copies**) of a batch and the typed naming choices.
pub struct BatchPane {
    photos: Vec<rohditor_sidecar::PhotoId>,
    /// The first photo, which the example name is made from.
    first: PhotoNameInfo,
    template: Entity<TextInput>,
    folder: Entity<TextInput>,
    collision: CollisionPolicy,
}

impl BatchPane {
    /// `on_change` runs after every edit of the fields.
    fn new<V: 'static>(
        photos: Vec<rohditor_sidecar::PhotoId>,
        naming: &BatchNaming,
        on_change: fn(&mut V, &mut Context<V>),
        cx: &mut Context<V>,
    ) -> Self {
        let mut field = |label: &'static str, placeholder: &'static str, text: String| {
            let input = cx.new(|cx| TextInput::new(label, placeholder, text, cx));
            cx.subscribe(&input, move |this, _, _: &Changed, cx| on_change(this, cx))
                .detach();
            input
        };
        let template = field("File name", "File name", naming.template.clone());
        let folder = field("Folder", "Next to each photo", folder_text(naming));
        // Bare until `ExportDialog::for_batch` has read the date and camera from the file.
        let first = photos
            .first()
            .map(|photo| {
                let mut info = PhotoNameInfo::from_path(photo.path());
                info.copy = photo.copy();
                info
            })
            .unwrap_or_default();
        Self {
            photos,
            first,
            template,
            folder,
            collision: naming.collision,
        }
    }

    /// Show `naming` in the fields, as when the dialog opens with it.
    pub(super) fn show(&mut self, naming: &BatchNaming, cx: &mut impl AppContext) {
        self.template
            .update(cx, |input, cx| input.set_text(naming.template.clone(), cx));
        self.folder
            .update(cx, |input, cx| input.set_text(folder_text(naming), cx));
        self.collision = naming.collision;
    }

    /// The naming that was typed, or what is wrong with it.
    pub(super) fn read(&self, cx: &App) -> Result<BatchNaming, String> {
        naming_from(
            self.template.read(cx).text(),
            self.folder.read(cx).text(),
            self.collision,
        )
    }
}

/// What the folder field shows: empty means next to each photo.
fn folder_text(naming: &BatchNaming) -> String {
    naming
        .folder
        .as_deref()
        .map(|folder| folder.display().to_string())
        .unwrap_or_default()
}

/// The naming for what was typed into the fields. An empty folder means next to each photo.
fn naming_from(
    template: &str,
    folder: &str,
    collision: CollisionPolicy,
) -> Result<BatchNaming, String> {
    let folder = folder.trim();
    let folder = if folder.is_empty() {
        None
    } else if Path::new(folder).is_dir() {
        Some(PathBuf::from(folder))
    } else {
        return Err("The folder does not exist.".to_owned());
    };
    let naming = BatchNaming {
        template: template.to_owned(),
        folder,
        collision,
    };
    naming
        .naming()
        .map(|_| naming)
        .map_err(|error| format!("The file name is not valid: {error}."))
}

impl ExportDialog {
    /// A dialog that exports `photos`, starting with the options of the last batch.
    pub fn for_batch(
        session: Entity<Session>,
        options: ExportOptions,
        naming: &BatchNaming,
        photos: Vec<rohditor_sidecar::PhotoId>,
        cx: &mut Context<Self>,
    ) -> Self {
        let mut dialog = Self::new(session, options, cx);
        let first = photos.first().cloned();
        dialog.batch = Some(BatchPane::new(
            photos,
            naming,
            |this: &mut Self, cx| {
                this.error = None;
                cx.notify();
            },
            cx,
        ));
        if let Some(first) = first {
            dialog.probe_first_photo(first, cx);
        }
        dialog
    }

    /// The date and camera of the first photo are only known from the file, which can be slow to
    /// read (a network drive), so the example name is bare until the probe returns.
    fn probe_first_photo(&mut self, photo: rohditor_sidecar::PhotoId, cx: &mut Context<Self>) {
        let probed = cx.background_spawn(async move {
            rohditor_engine::batch_export::photo_info_for(&RawlerDecoder::default(), &photo)
        });
        cx.spawn(async move |this, cx| {
            let info = probed.await;
            // The dialog may have been closed meanwhile.
            let _ = this.update(cx, |dialog, cx| {
                if let Some(batch) = dialog.batch.as_mut() {
                    batch.first = info;
                    cx.notify();
                }
            });
        })
        .detach();
    }

    pub(super) fn photo_count(&self) -> Option<usize> {
        self.batch.as_ref().map(|batch| batch.photos.len())
    }

    /// Folder, file name and what to do when the file exists.
    pub(super) fn batch_section(&self, cx: &mut Context<Self>) -> Option<impl IntoElement + use<>> {
        let batch = self.batch.as_ref()?;
        let dialog = cx.entity();
        let collision = choice(
            "collision",
            "If the file exists",
            &COLLISIONS,
            batch.collision,
            move |policy, _, cx| {
                dialog.update(cx, |dialog, cx| {
                    if let Some(batch) = dialog.batch.as_mut() {
                        batch.collision = policy;
                    }
                    dialog.error = None;
                    cx.notify();
                });
            },
        );
        let folder = div()
            .flex()
            .items_center()
            .gap_2()
            .child(text_field(&batch.folder, "batch-folder"))
            .child(button(
                "choose-folder",
                "Choose…",
                cx.listener(|this, _, _, cx| this.choose_folder(cx)),
            ));
        let example = match batch.read(cx) {
            Ok(naming) => naming
                .example(&batch.first, &self.options.extension())
                .map_err(|error| error.to_string()),
            Err(error) => Err(error),
        };
        let theme = theme();
        let example = match example {
            Ok(name) => div().text_color(theme.muted).child(name),
            Err(error) => div().text_color(theme.error).child(error),
        };
        Some(
            div()
                .flex()
                .flex_col()
                .gap_2()
                .child(row("Folder", folder))
                .child(row(
                    "File name",
                    text_field(&batch.template, "batch-template"),
                ))
                .child(row(
                    "",
                    div()
                        .text_size(SMALL_FONT_SIZE)
                        .text_color(theme.faint)
                        .child("{name} {seq} {seq:4} {date} {camera}"),
                ))
                .child(row("Example", example.test_id("batch-example")))
                .child(row("If it exists", collision)),
        )
    }

    /// Let the user pick the destination folder in the system's dialog.
    fn choose_folder(&mut self, cx: &mut Context<Self>) {
        let Some(folder) = self.batch.as_ref().map(|batch| batch.folder.clone()) else {
            return;
        };
        let chosen = cx.prompt_for_paths(PathPromptOptions {
            files: false,
            directories: true,
            multiple: false,
            prompt: None,
        });
        cx.spawn(async move |_, cx| {
            if let Ok(Ok(Some(paths))) = chosen.await
                && let Some(path) = paths.into_iter().next()
            {
                // The dialog may have been closed meanwhile.
                folder.update(cx, |input, cx| {
                    input.set_text(path.display().to_string(), cx);
                });
            }
        })
        .detach();
    }

    /// Start the batch, or say what is wrong. `options` are the checked export options.
    pub(super) fn start_batch(&mut self, options: ExportOptions, cx: &mut Context<Self>) {
        let Some(batch) = self.batch.as_ref() else {
            return;
        };
        match batch.read(cx) {
            Ok(naming) => {
                let photos = batch.photos.clone();
                cx.emit(gpui::DismissEvent);
                self.session.update(cx, |session, cx| {
                    session.start_batch(photos, options, naming, cx)
                });
            }
            Err(error) => {
                self.error = Some(error);
                cx.notify();
            }
        }
    }
}

/// A text input as wide as the dialog allows.
fn text_field(input: &Entity<TextInput>, id: &'static str) -> impl IntoElement + use<> {
    div()
        .test_id(id)
        .flex()
        .items_center()
        .flex_1()
        .min_w(px(0.0))
        .h(px(26.0))
        .px_2()
        .rounded(RADIUS)
        .bg(theme().editor)
        .child(input.clone())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_empty_folder_means_next_to_each_photo() {
        let naming = naming_from("{name}", "  ", CollisionPolicy::Skip).expect("valid");
        assert_eq!(naming.folder, None);
    }

    #[test]
    fn the_folder_must_exist() {
        let folder = std::env::temp_dir();
        let text = folder.display().to_string();
        let naming = naming_from("{name}", &text, CollisionPolicy::AutoRename).expect("exists");
        assert_eq!(naming.folder, Some(folder.clone()));
        assert_eq!(naming.collision, CollisionPolicy::AutoRename);

        let missing = folder.join("rohditor-no-such-folder");
        let error = naming_from(
            "{name}",
            &missing.display().to_string(),
            CollisionPolicy::Skip,
        )
        .expect_err("missing");
        assert_eq!(error, "The folder does not exist.");
    }

    #[test]
    fn a_bad_template_is_reported_with_the_reason() {
        let error = naming_from("{nope}", "", CollisionPolicy::Skip).expect_err("unknown token");
        assert!(error.starts_with("The file name is not valid: "), "{error}");
        assert!(naming_from("", "", CollisionPolicy::Skip).is_err());
    }
}
