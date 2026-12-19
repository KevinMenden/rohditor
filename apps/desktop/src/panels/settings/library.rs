//! Library folders and search index controls inside the Settings dialog.

use gpui::{AnyElement, App, Entity, PathPromptOptions, Role, SharedString, div, prelude::*};

use crate::library::Library;
use crate::theme::{RADIUS, SMALL_FONT_SIZE, theme};
use crate::ui::button::button;
use crate::ui::test_id::TestId as _;

/// Control button beside the "Library folders" setting row.
pub(super) fn add_folder_button(library: &Entity<Library>) -> AnyElement {
    let library = library.clone();
    button("add-library-folder", "Add Folder…", move |_, _, cx| {
        prompt_add_folder(library.clone(), cx);
    })
    .into_any_element()
}

/// Control buttons beside the "Search index" setting row.
pub(super) fn index_buttons(library: &Entity<Library>, scanning: bool) -> AnyElement {
    let rescan_lib = library.clone();
    let rebuild_lib = library.clone();
    div()
        .flex()
        .items_center()
        .gap_1p5()
        .child(button("rescan-index", "Rescan", move |_, _, cx| {
            if !scanning {
                rescan_lib.update(cx, |library, cx| library.rescan_index(cx));
            }
        }))
        .child(button("rebuild-index", "Rebuild Index", move |_, _, cx| {
            if !scanning {
                rebuild_lib.update(cx, |library, cx| library.rebuild_index(cx));
            }
        }))
        .into_any_element()
}

/// Status note under the "Search index" setting row.
pub(super) fn index_summary_note(library: &Library) -> SharedString {
    let state = library.index_state();
    let mut text = state.status_summary();
    if !state.scanning && state.stats.photo_count > 0 {
        let cameras = state.stats.camera_count;
        let lenses = state.stats.lens_count;
        let keywords = state.stats.keyword_count;
        text.push_str(&format!(
            " ({cameras} {}, {lenses} {}, {keywords} {})",
            if cameras == 1 { "camera" } else { "cameras" },
            if lenses == 1 { "lens" } else { "lenses" },
            if keywords == 1 { "keyword" } else { "keywords" },
        ));
    }
    if let Some(error) = &state.error {
        text.push_str(&format!(" — {error}"));
    }
    text.into()
}

/// List of configured library root folders, each with a Remove button.
pub(super) fn folders_list(
    library_entity: &Entity<Library>,
    library: &Library,
) -> Option<AnyElement> {
    let theme = theme();
    let roots = library.library_roots();
    if roots.is_empty() {
        return Some(
            div()
                .test_id("library-folders-empty")
                .pt_1p5()
                .text_size(SMALL_FONT_SIZE)
                .text_color(theme.faint)
                .child("No library folders added yet. Add a folder here or open one in Files.")
                .into_any_element(),
        );
    }
    let rows = roots.iter().enumerate().map(|(index, root)| {
        let missing = !root.is_dir();
        let remove_path = root.clone();
        let lib = library_entity.clone();
        div()
            .test_id(format!("library-folder:{index}"))
            .flex()
            .items_center()
            .justify_between()
            .gap_2()
            .px_2()
            .py_1()
            .rounded(RADIUS)
            .border_1()
            .border_color(theme.border)
            .bg(theme.editor)
            .child(
                div()
                    .flex()
                    .flex_col()
                    .flex_1()
                    .min_w_0()
                    .child(
                        div()
                            .truncate()
                            .text_size(SMALL_FONT_SIZE)
                            .text_color(if missing { theme.warning } else { theme.text })
                            .child(root.display().to_string()),
                    )
                    .when(missing, |el| {
                        el.child(
                            div()
                                .text_size(SMALL_FONT_SIZE)
                                .text_color(theme.faint)
                                .child("Folder not currently available (indexed photos kept)"),
                        )
                    }),
            )
            .child(
                div()
                    .id(("remove-library-folder", index))
                    .role(Role::Button)
                    .aria_label("Remove library folder")
                    .test_id(format!("remove-library-folder:{index}"))
                    .tab_index(0)
                    .px_2()
                    .py_0p5()
                    .rounded(RADIUS)
                    .border_1()
                    .border_color(theme.border)
                    .bg(theme.element)
                    .text_size(SMALL_FONT_SIZE)
                    .cursor_pointer()
                    .hover(move |s| s.bg(theme.hover))
                    .child("Remove")
                    .on_click(move |_, _, cx| {
                        lib.update(cx, |library, cx| library.remove_root(&remove_path, cx));
                    }),
            )
    });
    Some(
        div()
            .test_id("library-folders-list")
            .flex()
            .flex_col()
            .gap_1p5()
            .pt_2()
            .children(rows)
            .into_any_element(),
    )
}

fn prompt_add_folder(library: Entity<Library>, cx: &mut App) {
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
            library.update(cx, |library, cx| library.add_library_root(path, cx));
        }
    })
    .detach();
}
