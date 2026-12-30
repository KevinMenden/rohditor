//! The main folder for published albums.

use gpui::{AnyElement, App, Entity, PathPromptOptions, div, prelude::*};

use crate::session::Session;
use crate::theme::{SMALL_FONT_SIZE, theme};
use crate::ui::button::{button, small_button};
use crate::ui::test_id::TestId as _;

pub(super) fn choose_button(session: &Entity<Session>) -> AnyElement {
    let session = session.clone();
    button(
        "choose-publish-folder",
        "Choose Folder…",
        move |_, _, cx| {
            prompt_folder(session.clone(), cx);
        },
    )
    .into_any_element()
}

/// The chosen folder below the row, with a button to go back to none.
pub(super) fn folder_line(entity: &Entity<Session>, session: &Session) -> Option<AnyElement> {
    let folder = session.settings().publish_folder()?;
    let theme = theme();
    let entity = entity.clone();
    Some(
        div()
            .test_id("publish-folder-setting")
            .flex()
            .items_center()
            .justify_between()
            .gap_2()
            .pt_2()
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .text_size(SMALL_FONT_SIZE)
                    .text_color(theme.text)
                    .child(folder.display().to_string()),
            )
            .child(small_button(
                "clear-publish-folder",
                "Clear",
                move |_, _, cx| {
                    entity.update(cx, |session, cx| {
                        session.change_settings(|settings| settings.set_publish_folder(None), cx);
                    });
                },
            ))
            .into_any_element(),
    )
}

fn prompt_folder(session: Entity<Session>, cx: &mut App) {
    let chosen = cx.prompt_for_paths(PathPromptOptions {
        files: false,
        directories: true,
        multiple: false,
        prompt: None,
    });
    cx.spawn(async move |cx| {
        if let Ok(Ok(Some(paths))) = chosen.await
            && let Some(path) = paths.into_iter().next()
        {
            session.update(cx, |session, cx| {
                session.change_settings(|settings| settings.set_publish_folder(Some(path)), cx);
            });
        }
    })
    .detach();
}
