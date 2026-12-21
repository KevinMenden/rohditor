//! One thumbnail: the picture, its stars and label, and a spinner while the photo is worked on.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use gpui::{
    App, Bounds, ClickEvent, Context, Corners, Div, ElementId, Entity, IntoElement, MouseButton,
    MouseDownEvent, Pixels, Point, Render, RenderImage, Role, SharedString, Stateful, Window,
    canvas, div, prelude::*, px, size,
};

use rohditor_catalog::marks::{PhotoMarks, PickFlag};

use super::PhotoActivity;
use crate::assets::Icon;
use crate::library::{Library, ShownPhoto};
use crate::panels::photo_menu::{
    add_to_album, export_selection, paste_settings, path_entries, remove_from_album, sync_settings,
};
use crate::theme::{RADIUS, SMALL_FONT_SIZE, label_color, theme};
use crate::ui::button::icon;
use crate::ui::overlays::Overlays;
use crate::ui::spinner::logo_spinner;
use crate::ui::test_id::TestId as _;
use crate::ui::tooltip::tooltip;

const MISSING_OPACITY: f32 = 0.4;
/// How much of a rejected photo's thumbnail shows through.
const REJECTED_OPACITY: f32 = 0.35;

/// A photo dragged from the filmstrip or gallery (for example into the agent message box).
#[derive(Debug, Clone)]
pub struct DraggedPhoto {
    pub path: PathBuf,
    pub name: String,
}

struct DraggedPhotoView {
    name: SharedString,
}

impl Render for DraggedPhotoView {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        let theme = theme();
        div()
            .flex()
            .items_center()
            .gap_1p5()
            .px_2()
            .py_1()
            .rounded(RADIUS)
            .border_1()
            .border_color(theme.accent)
            .bg(theme.elevated)
            .shadow_md()
            .text_size(SMALL_FONT_SIZE)
            .text_color(theme.text)
            .child(icon(Icon::Image, theme.accent))
            .child(self.name.clone())
    }
}

/// The cell of `photo`, as large as its parent. A right click shows the menu of the selection;
/// what a left click does is up to `on_click`.
pub fn thumbnail_cell(
    id: impl Into<ElementId>,
    photo: &ShownPhoto<'_>,
    activity: &PhotoActivity,
    (library, overlays): (&Entity<Library>, &Entity<Overlays>),
    on_click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> Stateful<Div> {
    let theme = theme();
    let name = SharedString::from(photo.name.to_owned());
    let (missing, selected, marks) = (photo.missing, photo.selected, photo.marks);
    let open = activity.open() == Some(photo.path);
    let working = photo.pending || activity.working_on(photo.path);
    let content = match photo.thumbnail {
        Some(thumbnail) => picture(Arc::clone(thumbnail.image())).into_any_element(),
        // The spinner takes its place.
        None if photo.pending => div().into_any_element(),
        None => placeholder(name.clone()).into_any_element(),
    };
    // Rejected photos stay in the strip, faded, until the filter hides them; their marks
    // stay readable.
    let rejected = marks.flag == PickFlag::Rejected;
    let content = div().size_full().child(content).when(rejected, |content| {
        content
            .opacity(REJECTED_OPACITY)
            .test_id(format!("rejected:{name}"))
    });
    let hint = match (missing, marks.is_unmarked()) {
        (true, _) => SharedString::from(format!("{name} is missing")),
        (false, true) => name.clone(),
        (false, false) => SharedString::from(format!("{name}, {}", describe(marks))),
    };
    let (library, overlays) = (library.clone(), overlays.clone());
    let menu_path = photo.path.to_path_buf();
    let drag_path = photo.path.to_path_buf();
    let drag_name = photo.name.to_owned();
    let cell = div()
        .id(id)
        .role(Role::ListItem)
        .aria_label(hint.clone())
        .aria_selected(selected)
        .relative()
        .size_full()
        .p_1()
        .rounded(RADIUS)
        .border_1()
        .border_color(if open {
            theme.accent
        } else {
            gpui::transparent_black()
        })
        .cursor_pointer()
        .when(missing, |cell| cell.opacity(MISSING_OPACITY))
        .child(content)
        .when(working, |cell| cell.child(working_overlay(&name)))
        .when(!marks.is_unmarked(), |cell| {
            cell.child(badge(marks).test_id(format!("marks:{name}")))
        })
        .test_id(format!("thumbnail:{name}"))
        .tooltip(tooltip(hint, None))
        .when(!missing, |cell| {
            cell.on_drag(
                DraggedPhoto {
                    path: drag_path,
                    name: drag_name,
                },
                |dragged, _, _, cx| {
                    cx.new(|_| DraggedPhotoView {
                        name: dragged.name.clone().into(),
                    })
                },
            )
        })
        .on_mouse_down(
            MouseButton::Right,
            move |event: &MouseDownEvent, window, cx| {
                show_menu(&library, &overlays, &menu_path, event.position, window, cx);
            },
        )
        .on_click(on_click);
    if selected {
        cell.bg(theme.selected)
    } else {
        cell.hover(move |style| style.bg(theme.hover))
    }
}

/// The menu of the selection, which `path` becomes unless it is part of it.
fn show_menu(
    library: &Entity<Library>,
    overlays: &Entity<Overlays>,
    path: &Path,
    at: Point<Pixels>,
    window: &mut Window,
    cx: &mut App,
) {
    library.update(cx, |library, cx| library.select_for_menu(path, cx));
    let mut entries = vec![
        add_to_album(),
        export_selection(),
        paste_settings(),
        sync_settings(),
    ];
    if library.read(cx).shown_album().is_some() {
        entries.push(remove_from_album());
    }
    entries.extend(path_entries(path));
    overlays.update(cx, |overlays, cx| {
        overlays.show_menu(at, entries, window, cx);
    });
}

/// The marks in words, for the tooltip and screen readers: `3 stars, Red, Picked`.
fn describe(marks: PhotoMarks) -> String {
    let stars = match marks.rating {
        0 => None,
        1 => Some("1 star".to_owned()),
        rating => Some(format!("{rating} stars")),
    };
    let label = marks.label.map(|label| label.label().to_owned());
    let flag = (marks.flag != PickFlag::Unflagged).then(|| marks.flag.label().to_owned());
    stars
        .into_iter()
        .chain(label)
        .chain(flag)
        .collect::<Vec<_>>()
        .join(", ")
}

/// The pick flag, the stars and the label's swatch along the bottom of the thumbnail.
fn badge(marks: PhotoMarks) -> gpui::Div {
    let theme = theme();
    let glyph = |icon: Icon| gpui::svg().path(icon.path()).size(px(9.0)).flex_none();
    let flag = match marks.flag {
        PickFlag::Unflagged => None,
        PickFlag::Picked => Some(glyph(Icon::Flag).text_color(theme.text)),
        PickFlag::Rejected => Some(glyph(Icon::Close).text_color(theme.text)),
    };
    let stars = (0..marks.rating).map(|_| glyph(Icon::Star).text_color(theme.accent));
    let swatch = marks.label.map(|label| {
        div()
            .size(px(9.0))
            .flex_none()
            .rounded_full()
            .border_1()
            .border_color(theme.panel)
            .bg(label_color(label))
    });
    div()
        .absolute()
        .left(px(6.0))
        .bottom(px(6.0))
        .flex()
        .items_center()
        .gap(px(1.0))
        .px_1()
        .py(px(2.0))
        .rounded(RADIUS)
        .bg(theme.panel.opacity(0.8))
        .when_some(flag, |row, flag| {
            let more = marks.rating > 0 || marks.label.is_some();
            row.child(flag)
                .when(more, |row| row.child(div().w(px(2.0))))
        })
        .children(stars)
        .when_some(swatch, |row, swatch| {
            row.child(div().w(px(2.0))).child(swatch)
        })
}

/// The image as large as fits.
fn picture(image: Arc<RenderImage>) -> impl IntoElement {
    canvas(
        |_, _, _| (),
        move |bounds, (), window, _| {
            let pixels = image.size(0);
            let (width, height) = (pixels.width.0 as f32, pixels.height.0 as f32);
            let scale =
                (bounds.size.width.as_f32() / width).min(bounds.size.height.as_f32() / height);
            let target =
                Bounds::centered_at(bounds.center(), size(px(width * scale), px(height * scale)));
            let corners = Corners::all(px(2.0));
            // Fails only when the atlas cannot grow; the cell stays usable.
            let _ = window.paint_image(target, target, corners, image, 0, false);
        },
    )
    .size_full()
}

/// The spinner over a photo that is being worked on: its thumbnail being made, or the photo
/// being opened, rendered or exported.
fn working_overlay(name: &str) -> impl IntoElement {
    div()
        .absolute()
        .inset_0()
        .flex()
        .items_center()
        .justify_center()
        .child(logo_spinner("working"))
        .test_id(format!("working:{name}"))
}

/// Instead of a thumbnail that there is none of: the name.
fn placeholder(name: SharedString) -> impl IntoElement {
    let theme = theme();
    div()
        .size_full()
        .flex()
        .flex_col()
        .items_center()
        .justify_center()
        .gap_1()
        .child(icon(Icon::Image, theme.faint))
        .child(
            div()
                .max_w_full()
                .truncate()
                .text_size(SMALL_FONT_SIZE)
                .text_color(theme.muted)
                .child(name),
        )
}
