//! Copying settings from the open photo, pasting them onto the selection and syncing.

use std::path::PathBuf;

use gpui::{AppContext as _, Context, Window};
use rohditor_engine::copy_paste::{PasteOutcome, PhotoPaste};

use super::Workspace;
use crate::panels::copy_paste::{CopyForm, PasteSummaryDialog, Purpose};
use crate::session::without_photo;
use crate::ui::overlays::ToastKind;

impl Workspace {
    fn open_photo_path(&self, cx: &Context<Self>) -> Option<PathBuf> {
        let session = self.session.read(cx);
        session.document().map(|document| document.path.clone())
    }

    fn toast_error(&mut self, text: &str, cx: &mut Context<Self>) {
        self.overlays.update(cx, |overlays, cx| {
            overlays.toast(ToastKind::Error, text.to_owned(), cx);
        });
    }

    /// Ask which sections of the open photo's settings to copy.
    pub(super) fn open_copy(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.open_copy_form(Purpose::Copy, window, cx);
    }

    /// Ask which sections to copy, then paste them onto the selected photos other than the open
    /// one.
    pub(super) fn open_sync(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(open) = self.open_photo_path(cx) else {
            return self.toast_error("Open a photo to sync the others with it.", cx);
        };
        let photos = without_photo(self.library.read(cx).selected_photos(), &open);
        if photos.is_empty() {
            return self.toast_error("Select the photos to sync with the open one.", cx);
        }
        self.open_copy_form(Purpose::Sync(photos), window, cx);
    }

    fn open_copy_form(&mut self, purpose: Purpose, window: &mut Window, cx: &mut Context<Self>) {
        if self.open_photo_path(cx).is_none() {
            return self.toast_error("Open a photo to copy its settings.", cx);
        }
        let session = self.session.clone();
        self.overlays.update(cx, |overlays, cx| {
            let form = cx.new(|cx| CopyForm::new(session, purpose, cx));
            overlays.show_dialog(form, window, cx);
        });
    }

    /// Paste the copied settings onto the selected photos, or else the open photo.
    pub(super) fn paste_copied(&mut self, cx: &mut Context<Self>) {
        if self.session.read(cx).copied_settings().is_none() {
            return self.toast_error("Copy settings from a photo first.", cx);
        }
        let mut photos = self.library.read(cx).selected_photos();
        if photos.is_empty() {
            photos.extend(self.open_photo_path(cx));
        }
        if photos.is_empty() {
            return self.toast_error("Select the photos to paste the settings onto.", cx);
        }
        self.session
            .update(cx, |session, cx| session.paste_settings(photos, cx));
    }

    /// Tell what a paste did: a toast for one photo, a list for several.
    pub(super) fn settings_pasted(
        &mut self,
        photos: &[PhotoPaste],
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let pasted: Vec<PathBuf> = photos
            .iter()
            .filter(|entry| matches!(entry.outcome, PasteOutcome::Pasted))
            .map(|entry| entry.photo.clone())
            .collect();
        if !pasted.is_empty() {
            self.library.update(cx, |library, _| {
                for photo in pasted {
                    library.notify_sidecar_saved(photo);
                }
            });
        }
        let open = self.open_photo_path(cx);
        self.overlays.update(cx, |overlays, cx| match photos {
            [one] => match &one.outcome {
                PasteOutcome::Pasted => overlays.toast(ToastKind::Success, "Pasted settings", cx),
                // The open photo says so itself.
                PasteOutcome::Unchanged if open.as_ref() == Some(&one.photo) => {}
                PasteOutcome::Unchanged => {
                    overlays.toast(
                        ToastKind::Success,
                        "The photo already has these settings",
                        cx,
                    );
                }
                PasteOutcome::Failed(reason) => {
                    let text = format!("Could not paste the settings: {reason}");
                    overlays.toast(ToastKind::Error, text, cx);
                }
            },
            _ => {
                let dialog = cx.new(|cx| PasteSummaryDialog::new(photos.to_vec(), cx));
                overlays.show_dialog(dialog, window, cx);
            }
        });
    }
}
