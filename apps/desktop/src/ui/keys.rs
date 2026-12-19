//! Keys shared by the widgets. What they mean is up to the view that handles the action.

use std::rc::Rc;

use gpui::{Action, App, KeyBinding, KeyBindingContextPredicate, NoAction, actions};

use super::{menu, overlays, selectable, text_input};

actions!(
    ui,
    [
        Confirm,
        Cancel,
        SelectNext,
        SelectPrevious,
        FocusNext,
        FocusPrevious,
    ]
);

pub fn bind(cx: &mut App) {
    use text_input as input;

    cx.bind_keys([
        KeyBinding::new("tab", FocusNext, None),
        KeyBinding::new("shift-tab", FocusPrevious, None),
        KeyBinding::new("escape", Cancel, Some(overlays::CONTEXT)),
    ]);
    for context in [input::CONTEXT, menu::CONTEXT] {
        cx.bind_keys([
            KeyBinding::new("enter", Confirm, Some(context)),
            KeyBinding::new("escape", Cancel, Some(context)),
            KeyBinding::new("down", SelectNext, Some(context)),
            KeyBinding::new("up", SelectPrevious, Some(context)),
        ]);
    }
    let text = Some(input::CONTEXT);
    cx.bind_keys([
        KeyBinding::new("backspace", input::Backspace, text),
        KeyBinding::new("delete", input::Delete, text),
        KeyBinding::new("left", input::Left, text),
        KeyBinding::new("right", input::Right, text),
        KeyBinding::new("shift-left", input::SelectLeft, text),
        KeyBinding::new("shift-right", input::SelectRight, text),
        KeyBinding::new("home", input::Home, text),
        KeyBinding::new("end", input::End, text),
        KeyBinding::new("shift-home", input::SelectHome, text),
        KeyBinding::new("shift-end", input::SelectEnd, text),
    ]);
    // After the arrows above, so that a multi-line input's own take precedence.
    let lines = Some(input::MULTILINE_CONTEXT);
    cx.bind_keys([
        KeyBinding::new("shift-enter", input::Newline, lines),
        KeyBinding::new("up", input::Up, lines),
        KeyBinding::new("down", input::Down, lines),
        KeyBinding::new("shift-up", input::SelectUp, lines),
        KeyBinding::new("shift-down", input::SelectDown, lines),
    ]);
    let secondary = [
        secondary_key("secondary-a", input::SelectAll, input::CONTEXT, cx),
        secondary_key("secondary-c", input::Copy, input::CONTEXT, cx),
        secondary_key("secondary-a", input::SelectAll, selectable::CONTEXT, cx),
        secondary_key("secondary-c", input::Copy, selectable::CONTEXT, cx),
        secondary_key("secondary-x", input::Cut, input::CONTEXT, cx),
        secondary_key("secondary-v", input::Paste, input::CONTEXT, cx),
        // Not the photo's undo while typing.
        secondary_key("secondary-z", NoAction {}, input::CONTEXT, cx),
        secondary_key("secondary-shift-z", NoAction {}, input::CONTEXT, cx),
    ];
    cx.bind_keys(secondary);
}

/// A binding of a `secondary-` key (Cmd on macOS, else Ctrl). `KeyBinding::new` cannot read
/// those: which key it is comes from the platform, through the `App`.
fn secondary_key(key: &str, action: impl Action, context: &str, cx: &App) -> KeyBinding {
    let context = Rc::new(KeyBindingContextPredicate::Identifier(context.into()));
    KeyBinding::load(key, Box::new(action), Some(context), false, None, cx)
        .expect("a valid secondary key")
}
