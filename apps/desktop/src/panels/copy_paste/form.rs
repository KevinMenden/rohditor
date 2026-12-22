//! The dialog that asks which sections of the open photo's settings to copy.

use gpui::{
    App, Context, DismissEvent, Entity, EventEmitter, FocusHandle, Focusable, IntoElement, Render,
    Role, Window, div, prelude::*, px,
};
use rohditor_catalog::PhotoId;
use rohditor_edit::RecipeSection;
use rohditor_engine::copy_paste::CopiedSettings;

use crate::panels::section_toggles::section_toggles;
use crate::session::Session;
use crate::theme::{SMALL_FONT_SIZE, theme};
use crate::ui::button::button;
use crate::ui::keys::{Cancel, Confirm};
use crate::ui::test_id::TestId as _;

/// What the chosen sections are for.
pub enum Purpose {
    /// Keep them for a paste.
    Copy,
    /// Paste them onto these photos right away.
    Sync(Vec<PhotoId>),
}

pub struct CopyForm {
    session: Entity<Session>,
    purpose: Purpose,
    /// Every section, and whether it is copied.
    sections: Vec<(RecipeSection, bool)>,
    error: Option<String>,
    focus: FocusHandle,
}

impl EventEmitter<DismissEvent> for CopyForm {}

impl Focusable for CopyForm {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

impl CopyForm {
    /// Starts with the sections that describe a taste; the ones that belong to this photo (white
    /// balance, lens, crop, masks) are left to opt into.
    pub fn new(session: Entity<Session>, purpose: Purpose, cx: &mut Context<Self>) -> Self {
        let defaults = CopiedSettings::default_sections();
        let sections = RecipeSection::ALL
            .into_iter()
            .map(|section| (section, defaults.contains(&section)));
        Self {
            session,
            purpose,
            sections: sections.collect(),
            error: None,
            focus: cx.focus_handle(),
        }
    }

    /// Stays open if it fails, so that it can be put right.
    fn accept(&mut self, cx: &mut Context<Self>) {
        let chosen: Vec<_> = self
            .sections
            .iter()
            .filter(|(_, on)| *on)
            .map(|(section, _)| *section)
            .collect();
        let result = self.session.update(cx, |session, cx| {
            session.copy_settings(&chosen, cx)?;
            if let Purpose::Sync(photos) = &self.purpose {
                session.paste_settings(photos.clone(), cx);
            }
            Ok::<(), String>(())
        });
        match result {
            Ok(()) => cx.emit(DismissEvent),
            Err(error) => self.error = Some(error),
        }
        cx.notify();
    }

    fn toggle(&mut self, index: usize, cx: &mut Context<Self>) {
        self.sections[index].1 ^= true;
        self.error = None;
        cx.notify();
    }
}

impl Render for CopyForm {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = theme();
        let (title, accept, hint) = match &self.purpose {
            Purpose::Copy => (
                "Copy Settings".to_owned(),
                "Copy",
                "The settings of the open photo, as they are now.".to_owned(),
            ),
            Purpose::Sync(photos) => (
                "Sync Settings".to_owned(),
                "Sync",
                format!(
                    "Make {} selected photo{} match the open one in these sections.",
                    photos.len(),
                    if photos.len() == 1 { "" } else { "s" }
                ),
            ),
        };
        let form = cx.entity();
        div()
            .id("copy-form")
            .role(Role::Dialog)
            .aria_label(title.clone())
            .test_id("copy-form")
            .track_focus(&self.focus)
            .on_action(cx.listener(|this, _: &Confirm, _, cx| this.accept(cx)))
            .on_action(cx.listener(|_, _: &Cancel, _, cx| cx.emit(DismissEvent)))
            .w(px(420.0))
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
            .child(
                div()
                    .text_size(SMALL_FONT_SIZE)
                    .text_color(theme.muted)
                    .child(hint),
            )
            .child(section_toggles(&self.sections, move |index, cx| {
                form.update(cx, |form, cx| form.toggle(index, cx));
            }))
            .children(self.error.clone().map(|error| {
                div()
                    .test_id("copy-error")
                    .relative()
                    .text_size(SMALL_FONT_SIZE)
                    .text_color(theme.error)
                    .child(error)
            }))
            .child(
                div()
                    .flex()
                    .justify_end()
                    .gap_2()
                    .child(button(
                        "cancel",
                        "Cancel",
                        cx.listener(|_, _, _, cx| cx.emit(DismissEvent)),
                    ))
                    .child(button(
                        "accept",
                        accept,
                        cx.listener(|this, _, _, cx| this.accept(cx)),
                    )),
            )
    }
}
