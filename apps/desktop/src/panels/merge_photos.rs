//! The **Merge Photos** dialog: what for, the base photo and, for less noise, the
//! strength.

use std::path::PathBuf;

use gpui::{
    App, AppContext as _, Context, DismissEvent, Div, Entity, EventEmitter, FocusHandle, Focusable,
    IntoElement, Render, Role, Task, Window, div, prelude::*, px,
};
use rohditor_engine::merge_photos::{BurstFiles, MergeMode, MergePhotosError};
use rohditor_merge::MergeStrength;
use rohditor_raw::RawlerDecoder;
use rohditor_sidecar::PhotoId;

use crate::session::{MergeChoices, Session};
use crate::theme::{SMALL_FONT_SIZE, theme};
use crate::ui::button::button;
use crate::ui::choice::choice;
use crate::ui::keys::{Cancel, Confirm};
use crate::ui::test_id::TestId as _;

/// What the photos are merged for: a [`MergeMode`] without its settings.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Purpose {
    LessNoise,
    Hdr,
}

const PURPOSES: [(Purpose, &str); 2] = [(Purpose::LessNoise, "Less noise"), (Purpose::Hdr, "HDR")];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Strength {
    Low,
    Standard,
    High,
}

const STRENGTHS: [(Strength, &str); 3] = [
    (Strength::Low, "Low"),
    (Strength::Standard, "Standard"),
    (Strength::High, "High"),
];

impl Strength {
    fn value(self) -> MergeStrength {
        match self {
            Self::Low => MergeStrength::new(0.3),
            Self::Standard => MergeStrength::default(),
            Self::High => MergeStrength::new(0.7),
        }
    }
}

/// Whether the photos can be merged for each purpose, or why not. Only their files tell.
struct Checks {
    less_noise: Result<(), MergePhotosError>,
    hdr: Result<(), MergePhotosError>,
}

impl Checks {
    /// Reads the metadata of every photo.
    fn run(photos: &[PathBuf]) -> Self {
        let burst = BurstFiles {
            decoder: &RawlerDecoder::default(),
            photos,
            is_cancelled: &|| false,
        };
        Self {
            less_noise: burst.check(0),
            hdr: burst.check_bracket(0).map(drop),
        }
    }

    fn of(&self, purpose: Purpose) -> &Result<(), MergePhotosError> {
        match purpose {
            Purpose::LessNoise => &self.less_noise,
            Purpose::Hdr => &self.hdr,
        }
    }

    /// HDR for photos whose exposures differ.
    fn suggestion(&self) -> Purpose {
        if self.less_noise.is_err() && self.hdr.is_ok() {
            Purpose::Hdr
        } else {
            Purpose::LessNoise
        }
    }
}

pub struct MergeDialog {
    session: Entity<Session>,
    focus: FocusHandle,
    photos: Vec<PhotoId>,
    /// `None` until it is chosen: the one the checks suggest.
    purpose: Option<Purpose>,
    /// `None` takes the best photo for the purpose.
    base: Option<usize>,
    strength: Strength,
    /// `None` while they run.
    checks: Option<Checks>,
    _checking: Task<()>,
}

impl EventEmitter<DismissEvent> for MergeDialog {}

impl Focusable for MergeDialog {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

impl MergeDialog {
    /// `photos` are at least two, each of another file.
    pub fn new(session: Entity<Session>, photos: Vec<PhotoId>, cx: &mut Context<Self>) -> Self {
        let paths: Vec<PathBuf> = photos.iter().map(|photo| photo.path().to_owned()).collect();
        // Reading the metadata of many photos can take a while (a network drive).
        let checked = cx.background_spawn(async move { Checks::run(&paths) });
        let checking = cx.spawn(async move |this, cx| {
            let checks = checked.await;
            // The dialog may have been closed meanwhile.
            let _ = this.update(cx, |dialog: &mut Self, cx| {
                dialog.checks = Some(checks);
                cx.notify();
            });
        });
        Self {
            session,
            focus: cx.focus_handle(),
            photos,
            purpose: None,
            base: None,
            strength: Strength::Standard,
            checks: None,
            _checking: checking,
        }
    }

    fn purpose(&self) -> Purpose {
        let suggested = || {
            self.checks
                .as_ref()
                .map_or(Purpose::LessNoise, Checks::suggestion)
        };
        self.purpose.unwrap_or_else(suggested)
    }

    /// Whether the photos can be merged for the current purpose; `None` while that is unknown.
    fn check(&self) -> Option<&Result<(), MergePhotosError>> {
        self.checks.as_ref().map(|checks| checks.of(self.purpose()))
    }

    /// Merge the photos, once it is known that they can be.
    fn accept(&mut self, cx: &mut Context<Self>) {
        if !matches!(self.check(), Some(Ok(()))) {
            return;
        }
        let choices = MergeChoices {
            mode: match self.purpose() {
                Purpose::LessNoise => MergeMode::LessNoise(self.strength.value()),
                Purpose::Hdr => MergeMode::Hdr,
            },
            base: self.base,
        };
        let photos = self.photos.clone();
        cx.emit(DismissEvent);
        self.session
            .update(cx, |session, cx| session.start_merge(photos, choices, cx));
    }

    /// What a choice does: change one field and redraw.
    fn set<T: 'static>(
        cx: &mut Context<Self>,
        change: fn(&mut Self, T),
    ) -> impl Fn(T, &mut Window, &mut App) + 'static {
        let dialog = cx.entity();
        move |value, _, cx| {
            dialog.update(cx, |dialog, cx| {
                change(dialog, value);
                cx.notify();
            });
        }
    }

    fn bases(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let names = self.photos.iter().enumerate().map(|(index, photo)| {
            let name = photo.path().file_name().unwrap_or_default();
            (Some(index), name.to_string_lossy().into_owned())
        });
        let best = match self.purpose() {
            Purpose::LessNoise => "Sharpest",
            Purpose::Hdr => "Middle exposure",
        };
        let options: Vec<_> = std::iter::once((None, best.to_owned()))
            .chain(names)
            .collect();
        div()
            .id("merge-bases")
            .max_h(px(160.0))
            .overflow_y_scroll()
            .child(choice(
                "merge-base",
                "Base photo",
                &options,
                self.base,
                Self::set(cx, |dialog, base| dialog.base = base),
            ))
    }

    /// The settings of the current purpose, or a word on what it does.
    fn purpose_rows(&self, cx: &mut Context<Self>) -> Vec<Div> {
        match self.purpose() {
            Purpose::LessNoise => {
                let strength = choice(
                    "merge-strength",
                    "Strength",
                    &STRENGTHS,
                    self.strength,
                    Self::set(cx, |dialog, strength| dialog.strength = strength),
                );
                vec![
                    row("Strength", strength),
                    note("High leaves the least noise, but what moved can leave faint traces."),
                ]
            }
            Purpose::Hdr => vec![note(
                "It opens as bright as the base photo. Lower Exposure to see the highlights that \
                 the darker photos add.",
            )],
        }
    }
}

impl Render for MergeDialog {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = theme();
        let mode = choice(
            "merge-mode",
            "Merge for",
            &PURPOSES,
            self.purpose(),
            Self::set(cx, |dialog, purpose| dialog.purpose = Some(purpose)),
        );
        let check = match self.check() {
            None => Some((theme.muted, "Checking the photos…".to_owned())),
            Some(Ok(())) => None,
            Some(Err(error)) => Some((
                theme.error,
                format!("These photos cannot be merged: {error}."),
            )),
        };
        let accept = matches!(self.check(), Some(Ok(()))).then(|| {
            button(
                "accept",
                "Merge",
                cx.listener(|this, _, _, cx| this.accept(cx)),
            )
        });
        div()
            .id("merge-dialog")
            .role(Role::Dialog)
            .aria_label("Merge Photos")
            .test_id("merge-dialog")
            .track_focus(&self.focus)
            .on_action(cx.listener(|this, _: &Confirm, _, cx| this.accept(cx)))
            .on_action(cx.listener(|_, _: &Cancel, _, cx| cx.emit(DismissEvent)))
            .w(px(440.0))
            .flex()
            .flex_col()
            .gap_3()
            .p_4()
            .rounded(px(8.0))
            .border_1()
            .border_color(theme.border)
            .bg(theme.elevated)
            .shadow_lg()
            .child(format!("Merge {} photos", self.photos.len()))
            .child(row("Merge for", mode))
            .child(row("Base photo", self.bases(cx)))
            .child(note(
                "The merged photo shows the moment of the base photo and starts with its edits.",
            ))
            .children(self.purpose_rows(cx))
            .children(check.map(|(color, text)| {
                div()
                    .test_id("merge-check")
                    .relative()
                    .text_size(SMALL_FONT_SIZE)
                    .text_color(color)
                    .child(text)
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
                    .children(accept),
            )
    }
}

/// A label with what it names.
fn row(label: &'static str, content: impl IntoElement) -> Div {
    div()
        .flex()
        .items_start()
        .gap_3()
        .child(
            div()
                .flex_none()
                .w(px(110.0))
                .py_0p5()
                .text_size(SMALL_FONT_SIZE)
                .text_color(theme().muted)
                .child(label),
        )
        .child(div().flex_1().min_w_0().child(content))
}

/// An explanation under a choice.
fn note(text: &'static str) -> Div {
    row(
        "",
        div()
            .text_size(SMALL_FONT_SIZE)
            .text_color(theme().faint)
            .child(text),
    )
}
