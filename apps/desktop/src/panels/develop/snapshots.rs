//! The snapshots of the photo: click one to go back to it.

use std::time::{SystemTime, UNIX_EPOCH};

use gpui::{
    App, ClickEvent, Context, IntoElement, KeyBinding, MouseButton, MouseDownEvent, Role,
    SharedString, Window, actions, div, prelude::*, px,
};

use super::DevelopPanel;
use super::control::Control;
use super::section::section_box;
use crate::actions::NewSnapshot;
use crate::assets::Icon;
use crate::panels::controls::{ControlPanel as _, FocusControls as _, Header, SectionHeaders as _};
use crate::session::{Session, SnapshotEntry};
use crate::theme::{RADIUS, SMALL_FONT_SIZE, theme};
use crate::ui::button::command_button;
use crate::ui::confirm::Confirm;
use crate::ui::matching;
use crate::ui::menu::MenuEntry;
use crate::ui::name_form::NameForm;
use crate::ui::overlays::ToastKind;
use crate::ui::test_id::TestId as _;
use crate::ui::tooltip::tooltip;

actions!(snapshots, [RenameSnapshot, DeleteSnapshot]);

const CONTEXT: &str = "Snapshot";

pub(super) fn bind_keys(cx: &mut App) {
    let snapshot = Some(CONTEXT);
    cx.bind_keys([
        KeyBinding::new("f2", RenameSnapshot, snapshot),
        KeyBinding::new("delete", DeleteSnapshot, snapshot),
        KeyBinding::new("backspace", DeleteSnapshot, snapshot),
    ]);
}

impl DevelopPanel {
    /// Every listed snapshot has a focus, which it keeps.
    pub(super) fn list_snapshot_focus(&mut self, cx: &mut Context<Self>) {
        let snapshots = &self.model.snapshots;
        self.snapshot_focus
            .retain(|id, _| snapshots.iter().any(|snapshot| snapshot.id == *id));
        for snapshot in snapshots {
            self.snapshot_focus
                .entry(snapshot.id)
                .or_insert_with(|| cx.focus_handle().tab_stop(true));
        }
    }

    /// Ask for a name and save the current edit under it.
    pub fn new_snapshot(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        // There is no edit to save, or the list does not have the snapshot before this one yet.
        if self.model.recipes.is_none() || self.model.changing_snapshots {
            return;
        }
        let suggested = format!("Snapshot {}", self.model.snapshots.len() + 1);
        let panel = cx.entity();
        let create = move |name: &str, cx: &mut App| {
            panel.update(cx, |panel, cx| {
                let session = panel.session.clone();
                session.update(cx, |session, cx| session.create_snapshot(name, cx))?;
                panel.expand(Control::Snapshots);
                cx.notify();
                Ok(())
            })
        };
        let form = cx.new(|cx| NameForm::new("New Snapshot", "Create", suggested, create, cx));
        self.overlays.update(cx, |overlays, cx| {
            overlays.show_dialog(form, window, cx);
        });
    }

    fn apply_snapshot(&mut self, id: u64, cx: &mut Context<Self>) {
        self.choose(|session, cx| session.apply_snapshot(id, cx), cx);
    }

    fn rename_snapshot(
        &mut self,
        snapshot: &SnapshotEntry,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let (session, id) = (self.session.clone(), snapshot.id);
        let rename = move |name: &str, cx: &mut App| {
            session.update(cx, |session, cx| session.rename_snapshot(id, name, cx))
        };
        let name = snapshot.name.to_string();
        let form = cx.new(|cx| NameForm::new("Rename Snapshot", "Rename", name, rename, cx));
        self.overlays.update(cx, |overlays, cx| {
            overlays.show_dialog(form, window, cx);
        });
    }

    fn update_snapshot(
        &mut self,
        snapshot: &SnapshotEntry,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let id = snapshot.id;
        self.confirm_change(
            format!("Update the snapshot \"{}\"?", snapshot.name),
            "The photo's current edit replaces the one it holds.",
            "Update",
            move |session, cx| session.update_snapshot(id, cx),
            window,
            cx,
        );
    }

    fn delete_snapshot(
        &mut self,
        snapshot: &SnapshotEntry,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let id = snapshot.id;
        self.confirm_change(
            format!("Delete the snapshot \"{}\"?", snapshot.name),
            "The photo keeps its current edit.",
            "Delete",
            move |session, cx| session.delete_snapshot(id, cx),
            window,
            cx,
        );
    }

    /// Ask before a change that undo does not take back.
    fn confirm_change(
        &self,
        title: String,
        message: &'static str,
        accept: &'static str,
        change: impl Fn(&mut Session, &mut Context<Session>) -> Result<(), String> + 'static,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let (session, toasts) = (self.session.clone(), self.overlays.clone());
        let on_accept = move |_: &mut Window, cx: &mut App| {
            if let Err(error) = session.update(cx, |session, cx| change(session, cx)) {
                toasts.update(cx, |toasts, cx| toasts.toast(ToastKind::Error, error, cx));
            }
        };
        let question = cx.new(|cx| Confirm::new(title, message, accept, on_accept, cx));
        self.overlays.update(cx, |overlays, cx| {
            overlays.show_dialog(question, window, cx);
        });
    }

    fn snapshot_menu(
        &self,
        snapshot: &SnapshotEntry,
        event: &MouseDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let entry =
            |label,
             key: Option<&'static str>,
             run: fn(&mut Self, &SnapshotEntry, &mut Window, &mut Context<Self>)| {
                let (panel, snapshot) = (cx.entity(), snapshot.clone());
                MenuEntry::new(label, move |window, cx| {
                    panel.update(cx, |panel, cx| run(panel, &snapshot, window, cx));
                })
                .key(key.map(Into::into))
            };
        let entries = vec![
            entry("Apply", Some("Enter"), |panel, snapshot, _, cx| {
                panel.apply_snapshot(snapshot.id, cx);
            }),
            entry("Rename…", Some("F2"), Self::rename_snapshot),
            entry("Update with Current Edit…", None, Self::update_snapshot),
            entry("Delete…", Some("Delete"), Self::delete_snapshot),
        ];
        self.overlays.update(cx, |overlays, cx| {
            overlays.show_menu(event.position, entries, window, cx);
        });
    }

    pub(super) fn snapshots(&self, cx: &mut Context<Self>) -> Option<impl IntoElement + use<>> {
        let query = self.query(cx);
        let found = |name: &str| matching::words(&format!("Snapshots {name}"), &query);
        let snapshots = self.model.snapshots.iter();
        let listed: Vec<_> = snapshots.filter(|snapshot| found(&snapshot.name)).collect();
        if self.edited_only || (listed.is_empty() && !found("")) {
            return None;
        }
        let open = self.is_open(Control::Snapshots, cx);
        let mut notes = Vec::new();
        if open && listed.is_empty() {
            notes.push("No snapshots yet".to_owned());
        }
        if open && let Some(document) = self.session.read(cx).document() {
            notes.extend_from_slice(document.snapshot_warnings());
        }
        let notes = notes.into_iter().map(|text| {
            div()
                .pl_2()
                .text_size(SMALL_FONT_SIZE)
                .text_color(theme().faint)
                .child(text)
        });
        let rows: Vec<_> = listed
            .into_iter()
            .filter(|_| open)
            .map(|snapshot| self.snapshot(snapshot, cx))
            .collect();
        // Beside the title, where it moves nothing when it comes and goes.
        let saving = self.model.changing_snapshots.then(|| {
            div()
                .text_size(SMALL_FONT_SIZE)
                .text_color(theme().faint)
                .child("Saving…")
        });
        let new = command_button(
            "new-snapshot",
            Icon::Plus,
            NewSnapshot,
            !self.model.changing_snapshots,
        );
        Some(
            section_box(open)
                .gap(px(3.0))
                .child(
                    div()
                        .flex()
                        .items_center()
                        .child(self.title(Header::plain(Control::Snapshots, "Snapshots"), cx))
                        .children(saving)
                        .child(new),
                )
                .children(notes)
                .children(rows),
        )
    }

    fn snapshot(
        &self,
        snapshot: &SnapshotEntry,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let theme = theme();
        let id = snapshot.id;
        // Listed together with its focus.
        let focus = self.snapshot_focus.get(&id).cloned();
        let revealer = focus
            .clone()
            .map(|focus| self.focus_revealer(focus, false, cx));
        let [opened, renamed, deleted] = std::array::from_fn(|_| snapshot.clone());
        div()
            .id(("snapshot", id))
            .role(Role::Button)
            .aria_label(format!("Apply snapshot {}", snapshot.name))
            .key_context(CONTEXT)
            .when_some(focus, |row, focus| row.track_focus(&focus))
            .test_id(format!("snapshot:{}", snapshot.name))
            .relative()
            .children(revealer)
            .flex()
            .items_center()
            .h(px(24.0))
            .px_2()
            .rounded(RADIUS)
            .border_1()
            .border_color(gpui::transparent_black())
            .focus_visible(move |style| style.border_color(theme.accent))
            .bg(theme.element)
            .hover(move |style| style.bg(theme.hover))
            .cursor_pointer()
            .text_color(if snapshot.current {
                theme.text
            } else {
                theme.muted
            })
            .tooltip(tooltip(saved_ago(snapshot.saved_at, now()), None))
            .child(div().min_w_0().truncate().child(snapshot.name.clone()))
            .on_mouse_down(MouseButton::Left, |_, window, _| window.prevent_default())
            .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                this.apply_snapshot(id, cx);
            }))
            .on_mouse_down(
                MouseButton::Right,
                cx.listener(move |this, event, window, cx| {
                    this.snapshot_menu(&opened, event, window, cx);
                }),
            )
            .on_action(cx.listener(move |this, _: &RenameSnapshot, window, cx| {
                this.rename_snapshot(&renamed, window, cx);
            }))
            .on_action(cx.listener(move |this, _: &DeleteSnapshot, window, cx| {
                this.delete_snapshot(&deleted, window, cx);
            }))
    }
}

fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |elapsed| elapsed.as_secs())
}

/// How long ago a snapshot was saved. Relative, so it needs no time zone.
fn saved_ago(saved_at: u64, now: u64) -> SharedString {
    const MINUTE: u64 = 60;
    const HOUR: u64 = 60 * MINUTE;
    const DAY: u64 = 24 * HOUR;
    let elapsed = now.saturating_sub(saved_at);
    let units = [(DAY, "day"), (HOUR, "hour"), (MINUTE, "minute")];
    let Some((length, unit)) = units.into_iter().find(|(length, _)| elapsed >= *length) else {
        return "Saved just now".into();
    };
    let count = elapsed / length;
    let plural = if count == 1 { "" } else { "s" };
    format!("Saved {count} {unit}{plural} ago").into()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_age_is_told_in_its_largest_unit() {
        let now = 1_000_000;
        let told = |elapsed: u64| saved_ago(now - elapsed, now).to_string();
        assert_eq!(told(59), "Saved just now");
        assert_eq!(told(60), "Saved 1 minute ago");
        assert_eq!(told(7_199), "Saved 1 hour ago");
        assert_eq!(told(3 * 86_400), "Saved 3 days ago");
        assert_eq!(
            saved_ago(now + 5, now),
            "Saved just now",
            "a clock set back"
        );
    }
}
