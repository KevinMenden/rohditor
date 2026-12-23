//! Announces the open photo's news as toasts.

use gpui::Context;
use rohditor_engine::open_document::file_name;

use rohditor_sidecar::CHANGED_EDIT_NAME;

use super::Workspace;
use crate::session::EditChangedOnDisk;
use crate::ui::overlays::ToastKind;

/// What was last announced, so that every change is announced once.
#[derive(Default, PartialEq)]
pub(super) struct Announced {
    document: Option<u64>,
    notice: Option<String>,
    error: Option<String>,
}

impl Workspace {
    pub(super) fn announce_disk_change(
        &mut self,
        change: &EditChangedOnDisk,
        cx: &mut Context<Self>,
    ) {
        let (kind, text) = match change {
            EditChangedOnDisk::Loaded => (
                ToastKind::Success,
                "This photo's edit was changed on disk and is loaded. Undo brings yours back."
                    .to_owned(),
            ),
            EditChangedOnDisk::KeptAsSnapshot(photo) => (
                ToastKind::Warning,
                format!(
                    "The edit of {} was also changed on disk. Yours is kept, and the other one \
                     is the snapshot \"{CHANGED_EDIT_NAME}\".",
                    file_name(photo.path())
                ),
            ),
        };
        self.overlays
            .update(cx, |overlays, cx| overlays.toast(kind, text, cx));
    }

    pub(super) fn announce(&mut self, cx: &mut Context<Self>) {
        let current = match self.session.read(cx).document() {
            Some(document) => Announced {
                document: Some(document.id),
                notice: document.notice.clone(),
                error: document.error.clone(),
            },
            None => Announced::default(),
        };
        if current == self.announced {
            return;
        }
        let same_photo = current.document == self.announced.document;
        let news = [
            (ToastKind::Success, &self.announced.notice, &current.notice),
            (ToastKind::Error, &self.announced.error, &current.error),
        ];
        for (kind, before, now) in news {
            let repeated = same_photo && before == now;
            if let Some(text) = now.clone().filter(|_| !repeated) {
                self.overlays
                    .update(cx, |overlays, cx| overlays.toast(kind, text, cx));
            }
        }
        self.announced = current;
    }
}
