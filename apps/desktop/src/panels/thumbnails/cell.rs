//! One thumbnail: the picture, its marks (`badge`), and a spinner while the photo is worked on.

use std::path::PathBuf;
use std::sync::Arc;

use gpui::{
    App, Bounds, ClickEvent, Context, Corners, Div, ElementId, Entity, IntoElement, MouseButton,
    MouseDownEvent, Pixels, Point, Render, RenderImage, Role, SharedString, Stateful, Window,
    canvas, div, prelude::*, px, size,
};

use rohditor_sidecar::PhotoId;
use rohditor_sidecar::marks::{PhotoMarks, PickFlag};

use super::PhotoActivity;
use super::badge::with_badges;
use crate::assets::Icon;
use crate::library::{Library, ShownPhoto};
use crate::panels::photo_menu::{
    add_to_album, apply_preset, compare_photos, create_virtual_copy, delete_virtual_copy,
    export_selection, merge_photos, paste_settings, path_entries, remove_from_album, sync_settings,
};
use crate::theme::{RADIUS, SMALL_FONT_SIZE, theme};
use crate::ui::button::icon;
use crate::ui::overlays::Overlays;
use crate::ui::spinner::logo_spinner;
use crate::ui::test_id::TestId as _;
use crate::ui::tooltip::tooltip;

const MISSING_OPACITY: f32 = 0.4;
/// How much of a rejected photo's thumbnail shows through.
const REJECTED_OPACITY: f32 = 0.35;

/// A photo dragged from the filmstrip or gallery (for example into the agent message box).
/// Named as an agent knows it ([`ShownPhoto::mention`]).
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
    let open = activity.open() == Some(&photo.id);
    let working = photo.pending || activity.working_on(&photo.id);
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
    let menu_id = photo.id.clone();
    let (drag_name, drag_path) = photo.mention();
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
        .map(|cell| with_badges(cell, photo))
        .test_id(match photo.copy {
            Some(copy) => format!("thumbnail:{name}:copy-{copy}"),
            None => format!("thumbnail:{name}"),
        })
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
                show_menu(&library, &overlays, &menu_id, event.position, window, cx);
            },
        )
        .on_click(on_click);
    if selected {
        cell.bg(theme.selected)
    } else {
        cell.hover(move |style| style.bg(theme.hover))
    }
}

/// The menu of the selection, which `photo` becomes unless it is part of it.
fn show_menu(
    library: &Entity<Library>,
    overlays: &Entity<Overlays>,
    photo: &PhotoId,
    at: Point<Pixels>,
    window: &mut Window,
    cx: &mut App,
) {
    library.update(cx, |library, cx| library.select_for_menu(photo, cx));
    let mut entries = vec![
        create_virtual_copy(),
        add_to_album(),
        export_selection(),
        paste_settings(),
        sync_settings(),
        apply_preset(),
    ];
    if photo.is_copy() {
        entries.insert(1, delete_virtual_copy());
    }
    if library.read(cx).selected_count() >= 2 {
        entries.push(compare_photos());
        entries.push(merge_photos());
    }
    if library.read(cx).shown_album().is_some() {
        entries.push(remove_from_album());
    }
    entries.extend(path_entries(photo.path()));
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
