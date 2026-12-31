//! How many photos of the linked albums a publish would export, and the mark that shows it.
//!
//! Counting reads every sidecar of an album. It is done in the background, and only when the
//! album is shown, its menu opens or it was published, so the mark can be behind an edit.

use std::collections::HashMap;

use gpui::{Context, IntoElement, Task, div, prelude::*};
use rohditor_engine::publish::PublishTarget;

use crate::assets::Icon;
use crate::panels::albums::AlbumsPanel;
use crate::session::BatchEnded;
use crate::theme::theme;
use crate::ui::button::icon;
use crate::ui::test_id::TestId as _;
use crate::ui::tooltip::tooltip;

/// Counts by the id of the publish target, which survives a rename of the album.
#[derive(Default)]
pub struct PublishCounts {
    known: HashMap<String, usize>,
    /// Dropping one stops waiting for it.
    running: HashMap<String, Task<()>>,
    /// The target and number of photos of the album shown when it was last counted.
    shown: Option<(PublishTarget, usize)>,
}

impl AlbumsPanel {
    /// Count the shown album when it was not shown before, or was changed.
    pub(in crate::panels::albums) fn count_shown_album(&mut self, cx: &mut Context<Self>) {
        let library = self.commands.library.read(cx);
        let album = library.shown_album().and_then(|name| library.album(name));
        let shown =
            album.and_then(|album| Some((album.publish_target()?.clone(), album.photos().len())));
        if self.publish.shown == shown {
            return;
        }
        let name = album.map(|album| album.name().to_owned());
        self.publish.shown = shown;
        if let Some(name) = name {
            self.count_unpublished(&name, cx);
        }
    }

    /// Find out how many photos of `album` a publish would export, if it is linked.
    pub(in crate::panels::albums) fn count_unpublished(
        &mut self,
        album: &str,
        cx: &mut Context<Self>,
    ) {
        let album = self.commands.library.read(cx).album(album).cloned();
        let Some((album, target)) =
            album.and_then(|album| Some((album.clone(), album.publish_target()?.id().to_owned())))
        else {
            return;
        };
        let counted =
            (self.commands.session).update(cx, |session, cx| session.count_unpublished(album, cx));
        let id = target.clone();
        let task = cx.spawn(async move |this, cx| {
            let counted = counted.await;
            // Gone only while the application quits.
            let _ = this.update(cx, |panel, cx| {
                match counted {
                    Ok(count) => {
                        panel.publish.known.insert(id, count);
                    }
                    // Publishing the album says what is wrong.
                    Err(error) => {
                        log::warn!("a published album could not be compared: {error}");
                        panel.publish.known.remove(&id);
                    }
                }
                cx.notify();
            });
        });
        // An older count of the album is not needed any more.
        self.publish.running.insert(target, task);
    }

    pub(in crate::panels::albums) fn publish_ended(
        &mut self,
        ended: &BatchEnded,
        cx: &mut Context<Self>,
    ) {
        if let Some(album) = &ended.published {
            self.count_unpublished(&album.name, cx);
        }
    }

    /// The mark of a linked album in its row: it stands out while there is something to publish.
    pub(in crate::panels::albums) fn publish_mark(
        &self,
        album: &str,
        cx: &Context<Self>,
    ) -> Option<impl IntoElement + use<>> {
        let target = self
            .commands
            .library
            .read(cx)
            .album(album)?
            .publish_target()?;
        let folder = target.folder().display();
        let count = self.publish.known.get(target.id()).copied().unwrap_or(0);
        let (id, color, text) = match count {
            0 => (
                "album-linked",
                theme().faint,
                format!("Published to {folder}"),
            ),
            1 => (
                "album-changed",
                theme().accent,
                format!("1 photo to publish to {folder}"),
            ),
            count => (
                "album-changed",
                theme().accent,
                format!("{count} photos to publish to {folder}"),
            ),
        };
        Some(
            div()
                .id("publish-mark")
                .test_id(format!("{id}:{album}"))
                .flex_none()
                .tooltip(tooltip(text, None))
                .child(icon(Icon::Export, color)),
        )
    }
}
