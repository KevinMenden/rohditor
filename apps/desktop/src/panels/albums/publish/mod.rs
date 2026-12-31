//! Publishing albums: linking one to a folder, exporting what is new or changed in it, and the
//! mark of the linked ones.

mod counts;
mod dialog;

use gpui::{App, Window, prelude::*};
use rohditor_engine::albums::Album;

pub(super) use counts::PublishCounts;
use dialog::PublishDialog;

use super::AlbumCommands;
use crate::ui::overlays::ToastKind;

/// Why no export or publish can start.
pub const EXPORT_RUNNING: &str = "An export is already running.";

impl AlbumCommands {
    /// Publish what is new or changed in an album. One that is not linked to a folder yet asks
    /// for it first.
    pub fn publish(&self, album: String, window: &mut Window, cx: &mut App) {
        let Some(album) = self.library.read(cx).album(&album).cloned() else {
            return;
        };
        if self.session.read(cx).batch().is_some() {
            return self.toast(ToastKind::Error, EXPORT_RUNNING.to_owned(), cx);
        }
        if album.publish_target().is_none() {
            return self.show_publish_dialog(album, window, cx);
        }
        self.session
            .update(cx, |session, cx| session.publish_album(album, false, cx));
    }

    /// Publish the album shown.
    pub fn publish_shown(&self, window: &mut Window, cx: &mut App) {
        match self.library.read(cx).shown_album().map(str::to_owned) {
            Some(album) => self.publish(album, window, cx),
            None => {
                let text = "Show the album to publish first.".to_owned();
                self.toast(ToastKind::Error, text, cx);
            }
        }
    }

    /// Change where and how a linked album is published.
    pub fn publish_settings(&self, album: String, window: &mut Window, cx: &mut App) {
        if let Some(album) = self.library.read(cx).album(&album).cloned() {
            self.show_publish_dialog(album, window, cx);
        }
    }

    fn show_publish_dialog(&self, album: Album, window: &mut Window, cx: &mut App) {
        let dialog = cx.new(|cx| PublishDialog::new(self.clone(), album, cx));
        self.overlays.update(cx, |overlays, cx| {
            overlays.show_dialog(dialog, window, cx);
        });
    }
}
