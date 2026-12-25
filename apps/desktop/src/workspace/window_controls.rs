//! What the window's frame leaves to us: moving the window by its title bar, the buttons that
//! minimize, maximize and close it, and its resize edges.

use gpui::{
    CursorStyle, Decorations, Div, Hsla, MouseButton, Pixels, ResizeEdge, Role, Stateful, Window,
    WindowControlArea, div, prelude::*, px, rgb, svg, white,
};

use crate::actions::Quit;
use crate::assets::Icon;
use crate::theme::theme;
use crate::ui::button::{command_button, icon_button};
use crate::ui::test_id::TestId as _;

const RESIZE_MARGIN: Pixels = px(5.0);
/// The width of a caption button on Windows 11.
const CAPTION_BUTTON_WIDTH: Pixels = px(46.0);

/// Who draws the window controls and handles presses on the title bar.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum WindowControls {
    /// The desktop draws them: the traffic lights on macOS, a whole title bar of its own on some
    /// Linux desktops. We only move the window.
    System,
    /// We draw them and act on them (Linux).
    Own,
    /// We draw them, and Windows acts on them: it asks which part of the window is under the
    /// pointer, and does the dragging, double clicks, Snap Layouts and buttons itself.
    Caption,
}

impl WindowControls {
    pub(super) fn of(window: &Window) -> Self {
        if cfg!(target_os = "windows") {
            // GPUI reports server decorations there, though it hides the system's title bar.
            Self::Caption
        } else if matches!(window.window_decorations(), Decorations::Client { .. }) {
            Self::Own
        } else {
            Self::System
        }
    }

    /// Let the title bar move the window, and maximize it with a double click.
    pub(super) fn moving_window(self, title_bar: Stateful<Div>) -> Stateful<Div> {
        if self == Self::Caption {
            return title_bar.window_control_area(WindowControlArea::Drag);
        }
        title_bar.on_mouse_down(MouseButton::Left, |event, window, _| {
            if event.click_count == 2 && cfg!(target_os = "macos") {
                // Zooms or minimizes, as the user chose in the system settings.
                window.titlebar_double_click();
            } else if event.click_count == 2 {
                window.zoom_window();
            } else {
                window.start_window_move();
            }
        })
    }

    /// The buttons at the right end of the title bar, where we draw them.
    pub(super) fn buttons(self, window: &Window) -> Option<Div> {
        match self {
            Self::System => None,
            Self::Own => Some(own_buttons()),
            Self::Caption => Some(caption_buttons(window.is_maximized())),
        }
    }
}

fn own_buttons() -> Div {
    div()
        .flex()
        .items_center()
        .gap_1()
        .pl_2()
        .child(icon_button(
            "minimize",
            Icon::Minimize,
            "Minimize",
            true,
            |_, window, _| {
                window.minimize_window();
            },
        ))
        .child(icon_button(
            "maximize",
            Icon::Maximize,
            "Maximize",
            true,
            |_, window, _| {
                window.zoom_window();
            },
        ))
        .child(command_button("close-window", Icon::Close, Quit, true))
}

/// Buttons as Windows draws them: as high as the title bar, flush with the window's corner, and
/// without tooltips, which would cover the Snap Layouts.
fn caption_buttons(maximized: bool) -> Div {
    let theme = theme();
    let (zoom, zoom_label) = if maximized {
        (Icon::Restore, "Restore")
    } else {
        (Icon::Maximize, "Maximize")
    };
    let hover = (theme.hover, theme.text);
    // The red Windows uses.
    let close_hover = (rgb(0xc42b1c).into(), white());
    div()
        .flex()
        .h_full()
        .pl_2()
        .child(caption_button(
            "minimize",
            Icon::Minimize,
            "Minimize",
            WindowControlArea::Min,
            hover,
        ))
        .child(caption_button(
            "maximize",
            zoom,
            zoom_label,
            WindowControlArea::Max,
            hover,
        ))
        // Closing asks the window whether it may close, which asks the same as `Quit`.
        .child(caption_button(
            "close-window",
            Icon::Close,
            "Close",
            WindowControlArea::Close,
            close_hover,
        ))
}

/// A button that Windows presses. It has no click handler, and must not stop the press: GPUI only
/// passes on to Windows what nothing here has handled.
fn caption_button(
    id: &'static str,
    glyph: Icon,
    label: &'static str,
    area: WindowControlArea,
    (hover_background, hover_glyph): (Hsla, Hsla),
) -> Stateful<Div> {
    div()
        .id(id)
        .group(id)
        .role(Role::Button)
        .aria_label(label)
        // Keeps the title bar behind it, which is a drag area, out of the hit test.
        .occlude()
        .window_control_area(area)
        .flex()
        .flex_none()
        .items_center()
        .justify_center()
        .w(CAPTION_BUTTON_WIDTH)
        .h_full()
        .hover(move |style| style.bg(hover_background))
        .child(
            svg()
                .path(glyph.path())
                .size(px(15.0))
                .flex_none()
                .text_color(theme().muted)
                .group_hover(id, move |style| style.text_color(hover_glyph)),
        )
        .test_id(format!("button:{id}"))
}

/// Grab areas along the window border, where the desktop does not provide them.
pub(super) fn resize_edges(window: &Window) -> Vec<Div> {
    let client = matches!(window.window_decorations(), Decorations::Client { .. });
    if !client || window.is_maximized() || window.is_fullscreen() {
        return Vec::new();
    }
    let edge = |edge: ResizeEdge, cursor: CursorStyle| {
        div()
            .absolute()
            .cursor(cursor)
            .on_mouse_down(MouseButton::Left, move |_, window, cx| {
                window.start_window_resize(edge);
                cx.stop_propagation();
            })
    };
    let m = RESIZE_MARGIN;
    vec![
        edge(ResizeEdge::Top, CursorStyle::ResizeUpDown)
            .top_0()
            .left_0()
            .right_0()
            .h(m),
        edge(ResizeEdge::Bottom, CursorStyle::ResizeUpDown)
            .bottom_0()
            .left_0()
            .right_0()
            .h(m),
        edge(ResizeEdge::Left, CursorStyle::ResizeLeftRight)
            .left_0()
            .top_0()
            .bottom_0()
            .w(m),
        edge(ResizeEdge::Right, CursorStyle::ResizeLeftRight)
            .right_0()
            .top_0()
            .bottom_0()
            .w(m),
        edge(ResizeEdge::BottomRight, CursorStyle::ResizeUpLeftDownRight)
            .right_0()
            .bottom_0()
            .size(m * 2.0),
    ]
}

#[cfg(test)]
mod tests {
    use std::cell::Cell;
    use std::rc::Rc;

    use gpui::{Context, FocusHandle, MouseDownEvent, PlatformInput, TestAppContext, point, size};

    use super::*;

    /// The title bar as on Windows, in a root that takes the focus when pressed, as the workspace
    /// does. It counts the presses that reach the drag area.
    struct TitleBar {
        focus: FocusHandle,
        drags: Rc<Cell<usize>>,
    }

    impl Render for TitleBar {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            let drags = self.drags.clone();
            let bar = div()
                .id("title-bar")
                .flex()
                .justify_end()
                .h(px(36.0))
                .on_mouse_down(MouseButton::Left, move |_, _, _| drags.set(drags.get() + 1))
                .child(caption_buttons(false));
            div()
                .id("root")
                .track_focus(&self.focus)
                .size_full()
                .child(WindowControls::Caption.moving_window(bar))
        }
    }

    #[gpui::test]
    fn caption_buttons_cover_the_drag_area_and_windows_gets_every_press(cx: &mut TestAppContext) {
        let drags = Rc::new(Cell::new(0));
        let counted = drags.clone();
        let (_, cx) = cx.add_window_view(move |_, cx| TitleBar {
            focus: cx.focus_handle(),
            drags: counted,
        });
        cx.simulate_resize(size(px(400.0), px(300.0)));
        // GPUI hands a press to Windows when nothing stopped it.
        let mut reaches_windows = |from_right: f32| {
            let press = PlatformInput::MouseDown(MouseDownEvent {
                button: MouseButton::Left,
                position: point(px(400.0 - from_right), px(1.0)),
                click_count: 1,
                ..MouseDownEvent::default()
            });
            cx.update(|window, cx| window.dispatch_event(press, cx).propagate)
        };

        // From the right: close, maximize, minimize, each 46 wide, at the very top edge.
        for from_right in [1.0, 47.0, 137.0] {
            assert!(reaches_windows(from_right));
        }
        assert_eq!(drags.get(), 0);

        assert!(reaches_windows(200.0));
        assert_eq!(drags.get(), 1);
    }
}
