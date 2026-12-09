//! Hold-to-peek: holding the key of "compare before" shows the before only while it is held. A
//! tap still toggles it.
//!
//! GPUI dispatches a binding again for every key repeat, and tells actions nothing about them, so
//! the key is watched before the bindings see it: repeats are swallowed, and the release ends a
//! long press. Interceptors don't see whether a key down is a repeat either: any key down before
//! the release is one, unless the press went quiet for longer than key repeats ever do.

use std::time::{Duration, Instant};

use gpui::{
    Context, KeyUpEvent, KeybindingKeystroke, Keystroke, KeystrokeEvent, Subscription, Window,
};
use rohditor_engine::view::ComparisonMode;

use super::Workspace;
use crate::actions::{Command, ToggleComparison, WORKSPACE_CONTEXT};
use crate::ui;

/// How long the key has to be held for its release to end the comparison again.
pub const HOLD: Duration = Duration::from_millis(400);

/// Key repeats come closer together than this, even the first one (macOS waits at most about two
/// seconds). A press with no key down or release for longer lost its release, for example to a
/// focus that left the workspace, and the next key down is a new press.
pub const REPEAT_GAP: Duration = Duration::from_millis(2500);

const MODE: ComparisonMode = ComparisonMode::Before;

/// The press of the key, until its release.
#[derive(Default)]
pub(super) struct Peek {
    press: Option<Press>,
}

struct Press {
    /// The key as pressed: its release has the same key, but may lack the modifiers and the
    /// character.
    key: String,
    at: Instant,
    /// The last key down of the press, the first or a repeat.
    last_down: Instant,
    /// Whether the press turned the before on, rather than off.
    turned_on: bool,
}

/// The key of "compare before", if it has one.
fn key() -> Option<KeybindingKeystroke> {
    let key = Keystroke::parse(Command::of(&ToggleComparison(MODE)).key?).ok()?;
    Some(KeybindingKeystroke::from_keystroke(key))
}

/// Matched as the binding is, so that it also works where the key needs a modifier (a
/// backslash is Option-Shift-7 on a German Mac keyboard).
fn is_key(key: &KeybindingKeystroke, pressed: &Keystroke) -> bool {
    pressed.should_match(key)
}

impl Workspace {
    /// Watch the key of "compare before" while the workspace lives.
    pub(super) fn watch_peek_key(window: &mut Window, cx: &mut Context<Self>) -> Vec<Subscription> {
        let Some(key) = key() else {
            return Vec::new();
        };
        let this = cx.weak_entity();
        let intercept = cx.intercept_keystrokes(move |event, _, cx| {
            if !is_key(&key, &event.keystroke) || !reaches_the_binding(event) {
                return;
            }
            let repeated = this.update(cx, |this, cx| {
                let now = Instant::now();
                let held = this
                    .peek
                    .press
                    .as_mut()
                    .filter(|press| now.duration_since(press.last_down) < REPEAT_GAP);
                if let Some(press) = held {
                    press.last_down = now;
                    return true;
                }
                let shown = this.session.read(cx).comparison().mode() == Some(MODE);
                this.peek.press = Some(Press {
                    key: event.keystroke.key.clone(),
                    at: now,
                    last_down: now,
                    turned_on: !shown,
                });
                false
            });
            if repeated.unwrap_or(false) {
                // A key repeat: the comparison stays as the first press left it.
                cx.stop_propagation();
            }
        });
        // A release in another application never arrives: leaving the window ends the press as
        // its release would.
        let deactivated = cx.observe_window_activation(window, |this, window, cx| {
            if !window.is_window_active() {
                this.end_peek(cx);
            }
        });
        vec![intercept, deactivated]
    }

    /// End a long press of the key of "compare before".
    pub(super) fn release_peek_key(&mut self, event: &KeyUpEvent, cx: &mut Context<Self>) {
        let pressed = self.peek.press.as_ref();
        if pressed.is_none_or(|press| press.key != event.keystroke.key) {
            return;
        }
        self.end_peek(cx);
    }

    /// End the press: a long one that turned the before on turns it off again, a tap leaves it.
    fn end_peek(&mut self, cx: &mut Context<Self>) {
        let Some(press) = self.peek.press.take() else {
            return;
        };
        let shown = self.session.read(cx).comparison().mode() == Some(MODE);
        if press.turned_on && shown && press.at.elapsed() >= HOLD {
            self.session
                .update(cx, |session, cx| session.toggle_comparison(MODE, cx));
        }
    }
}

/// Whether the workspace's binding gets the keystroke: not while a menu, dialog or text field
/// has the keys.
fn reaches_the_binding(event: &KeystrokeEvent) -> bool {
    let has = |name| {
        event
            .context_stack
            .iter()
            .any(|context| context.contains(name))
    };
    has(WORKSPACE_CONTEXT) && !has(ui::text_input::CONTEXT)
}
