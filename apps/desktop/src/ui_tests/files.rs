//! The file tree. Most of it needs no real photos.

use super::*;

/// `Trip` with `a.arw`, `b.arw`, `c.arw` and the folder `Day` with `d.arw`, none of which are
/// photos.
pub(super) fn scratch_tree(name: &str) -> PathBuf {
    let folder = std::env::temp_dir().join(format!("rohditor-desktop-tree-{name}"));
    drop(std::fs::remove_dir_all(&folder));
    let trip = folder.join("Trip");
    std::fs::create_dir_all(trip.join("Day")).expect("scratch folders");
    for file in ["a.arw", "b.arw", "c.arw", "Day/d.arw"] {
        std::fs::write(trip.join(file), b"not a photo").expect("scratch file");
    }
    trip
}

pub(super) fn selected(harness: &mut Harness) -> Vec<String> {
    let library = harness.library.clone();
    let paths = harness.cx.update(|cx| library.read(cx).selected());
    let name = |path: &PathBuf| path.file_name().map(|name| name.to_string_lossy().into());
    paths.iter().filter_map(name).collect()
}

pub(super) fn open_photo(harness: &mut Harness) -> Option<PathBuf> {
    harness.with_session(|session, _| session.document().map(|open| open.path.clone()))
}

/// With a library that remembers in `config`. The window has another one.
pub(super) fn with_config(config: &Path) -> Harness {
    let mut harness = Harness::new();
    let session = harness.session.clone();
    let config = Some(config.to_path_buf());
    harness.library = harness.cx.update(|cx| {
        cx.new(|cx| {
            let worker =
                LibraryWorker::start(None, None, Default::default()).expect("the catalog starts");
            Library::new(worker, config, &session, cx)
        })
    });
    harness
}

fn wait_for_row(harness: &mut Harness, path: &Path) {
    harness.wait_for_library("the row", |library| library.tree().row_of(path).is_some());
    harness.draw();
}

#[test]
#[ignore = "requires a wgpu adapter"]
fn folders_open_close_and_are_shown() {
    let trip = scratch_tree("folders");
    let mut harness = Harness::new();
    harness.find("button:open-folder");
    harness.open_folder(&trip);
    assert_eq!(harness.lookup("button:open-folder"), None);
    harness.find("file:a.arw");
    assert_eq!(harness.lookup("file:d.arw"), None);

    // The chevron opens without showing.
    let day = trip.join("Day");
    harness.click("chevron:Day");
    wait_for_row(&mut harness, &day.join("d.arw"));
    harness.find("file:d.arw");
    harness.cx.run_until_parked();
    let library = harness.library.clone();
    let shown = |harness: &mut Harness| {
        let library = library.clone();
        harness
            .cx
            .update(|cx| library.read(cx).folder().map(Path::to_path_buf))
    };
    assert_eq!(shown(&mut harness), Some(trip.clone()));
    // The first click shows it, the second closes it.
    harness.click("folder:Day");
    harness.wait_for_library("the other folder", |library| library.folder() == Some(&day));
    harness.draw();
    harness.find("file:d.arw");
    harness.click("folder:Day");
    assert_eq!(harness.lookup("file:d.arw"), None);
    harness.capture("file-tree");

    // A new file appears on a refresh.
    std::fs::write(trip.join("new.arw"), b"").expect("scratch file");
    harness.keys("f5");
    wait_for_row(&mut harness, &trip.join("new.arw"));
    harness.find("file:new.arw");

    harness.right_click("folder:Trip");
    harness.draw();
    harness.click("menu:Remove from Files");
    harness.find("button:open-folder");
    assert!(trip.join("a.arw").exists());
}

#[test]
#[ignore = "requires a wgpu adapter"]
fn photos_are_selected_with_ctrl_and_shift() {
    let trip = scratch_tree("selection");
    let mut harness = Harness::new();
    harness.open_folder(&trip);
    let secondary = harness.secondary();
    let shift = Modifiers::shift();
    harness.click_with("file:a.arw", secondary);
    harness.click_with("file:c.arw", secondary);
    assert_eq!(selected(&mut harness), ["a.arw", "c.arw"]);
    harness.click_with("file:a.arw", secondary);
    assert_eq!(selected(&mut harness), ["c.arw"]);
    harness.click_with("file:c.arw", secondary);
    harness.click_with("file:c.arw", secondary);
    harness.click_with("file:a.arw", shift);
    assert_eq!(selected(&mut harness), ["a.arw", "b.arw", "c.arw"]);
    harness.capture("file-tree-selection");
    assert_eq!(open_photo(&mut harness), None, "nothing was opened");

    harness.click("file:b.arw");
    assert_eq!(selected(&mut harness), ["b.arw"]);
    assert_eq!(open_photo(&mut harness), Some(trip.join("b.arw")));
    // The click left the focus where it was.
    harness.keys("right");
    assert_eq!(open_photo(&mut harness), Some(trip.join("c.arw")));
    assert_eq!(selected(&mut harness), ["c.arw"]);
}

#[test]
#[ignore = "requires a wgpu adapter"]
fn the_tree_works_by_keyboard() {
    let trip = scratch_tree("keyboard");
    let mut harness = Harness::new();
    harness.open_folder(&trip);
    let library = harness.library.clone();
    // Tab goes through the title bar's buttons first.
    let mut tabs = 0;
    loop {
        harness.keys("tab home");
        let cursor = |cx: &mut gpui::App| library.read(cx).tree().cursor().map(Path::to_path_buf);
        harness.keys("down");
        if harness.cx.update(cursor) == Some(trip.join("Day")) {
            break;
        }
        tabs += 1;
        assert!(tabs < 20, "Tab reaches the tree");
    }
    harness.keys("right");
    wait_for_row(&mut harness, &trip.join("Day/d.arw"));
    harness.keys("right");
    harness.capture("file-tree-keyboard");
    harness.keys("enter");
    assert_eq!(open_photo(&mut harness), Some(trip.join("Day/d.arw")));
    harness.keys("left left");
    assert_eq!(harness.lookup("file:d.arw"), None, "closed");
    harness.keys("end enter");
    assert_eq!(open_photo(&mut harness), Some(trip.join("c.arw")));
}

#[test]
#[ignore = "requires a wgpu adapter"]
fn an_opened_photo_is_revealed_and_its_folder_shown() {
    let trip = scratch_tree("reveal");
    let mut harness = Harness::new();
    harness.open_folder(&trip);
    let photo = trip.join("Day/d.arw");
    let path = photo.clone();
    harness.with_session(|session, cx| session.open_file(path, cx));
    wait_for_row(&mut harness, &photo);
    harness.find("file:d.arw");
    harness.wait_for_library("its folder", |library| {
        library.folder() == Some(&trip.join("Day"))
    });

    // One outside of the roots shows its folder, and adds no root.
    let other = scratch_tree("reveal-other");
    let path = other.join("a.arw");
    harness.with_session(|session, cx| session.open_file(path, cx));
    harness.wait_for_library("the other folder", |library| {
        library.folder() == Some(&other)
    });
    let library = harness.library.clone();
    let roots = harness
        .cx
        .update(|cx| library.read(cx).tree().roots().to_vec());
    assert_eq!(roots, [trip]);
}

#[test]
#[ignore = "requires a wgpu adapter"]
fn roots_and_the_shown_folder_are_remembered() {
    let trip = scratch_tree("remember");
    let config = scratch_config();
    let mut harness = with_config(&config);
    harness.open_folder(&trip);
    let library = harness.library.clone();
    let day = trip.join("Day");
    let folder = day.clone();
    harness
        .cx
        .update(|cx| library.update(cx, |library, cx| library.click_folder(folder, cx)));
    drop(harness);

    let mut harness = with_config(&config);
    let library = harness.library.clone();
    harness.cx.update(|cx| library.update(cx, Library::restore));
    harness.wait_for_library("the folder again", |library| {
        library.folder() == Some(&day) && library.tree().row_of(&day.join("d.arw")).is_some()
    });
    let roots = harness
        .cx
        .update(|cx| library.read(cx).tree().roots().to_vec());
    assert_eq!(roots, [trip]);
}

#[test]
#[ignore = "requires a wgpu adapter and ROHDITOR_RAW"]
fn a_photo_edited_in_a_newer_version_opens_with_a_notice_and_is_not_saved() {
    let Some((first, second)) = scratch_photos("newer-sidecar") else {
        return;
    };
    let id = rohditor_sidecar::PhotoId::original(&first);
    let mut recipe = rohditor_edit::EditRecipe::default();
    recipe.light.exposure_ev = 0.5;
    let sidecar = rohditor_sidecar::save_recipe(&id, &recipe).expect("save");
    let newer = std::fs::read_to_string(&sidecar).expect("read").replacen(
        "\"format_version\": 1",
        "\"format_version\": 9999",
        1,
    );
    std::fs::write(&sidecar, &newer).expect("write");

    let mut harness = Harness::new();
    harness.open(first);
    assert_eq!(harness.exposure(), 0.5);
    harness.capture("newer-sidecar");
    let warning =
        harness.with_session(|session, _| Some(session.document()?.edit_warning()?.to_owned()));
    assert!(warning.expect("a notice").contains("newer Rohditor"));

    // Half of the newer edit goes nowhere else.
    let exported = sidecar.with_file_name("exported.jpg");
    harness.with_session(|session, cx| {
        let sections = [rohditor_edit::RecipeSection::Tone];
        assert!(session.copy_settings(&sections, cx).is_err());
        assert!(session.save_preset("Half", &sections, false, cx).is_err());
        let document = session.document().expect("a photo is open").id;
        session.export_to(document, exported.clone());
        let document = session.document().expect("a photo is open");
        assert!(document.export_status.is_none());
        assert!(
            document
                .error
                .as_ref()
                .is_some_and(|error| error.contains("newer Rohditor"))
        );
    });
    assert!(!exported.exists());

    let start = harness.find(EXPOSURE).center();
    harness.press(start, 1);
    harness.drag_to(start + point(px(30.0), px(0.0)));
    harness.release(start + point(px(30.0), px(0.0)));
    assert!(harness.exposure() > 0.5, "it can be tried out");
    // Leaving a photo saves it.
    harness.open(second);
    let error = harness.with_session(|session, _| session.document()?.error.clone());
    assert_eq!(error, None);
    assert_eq!(std::fs::read_to_string(&sidecar).expect("read"), newer);
}

#[test]
#[ignore = "requires a wgpu adapter and ROHDITOR_RAW"]
fn a_deleted_virtual_copy_does_not_come_back_with_its_unsaved_edits() {
    let Some((first, _)) = scratch_photos("delete-copy") else {
        return;
    };
    let original = rohditor_sidecar::PhotoId::original(&first);
    let copy = rohditor_sidecar::create_copy(&original).expect("copy");
    let sidecar = rohditor_sidecar::sidecar_path(&copy).expect("path");
    let mut harness = Harness::new();
    harness.with_session(|session, cx| session.open_photo(copy.clone(), cx));
    harness.wait_until("the photo", frame_shown);
    harness.with_session(|session, cx| {
        session.toggle_black_and_white(cx);
        assert!(session.document().is_some_and(|open| open.is_dirty()));
        session.delete_copy(&copy, cx).expect("delete");
        assert!(session.document().is_none() && session.tabs().ids().is_empty());
        // Everything that is still to be saved is written now.
        session.shut_down(cx);
    });
    assert!(!sidecar.exists());
}

#[test]
#[ignore = "requires a wgpu adapter and ROHDITOR_RAW"]
fn deleting_a_virtual_copy_asks_with_its_file_name() {
    let Some((first, second)) = scratch_photos("name-copy") else {
        return;
    };
    let original = rohditor_sidecar::PhotoId::original(&first);
    let copy = rohditor_sidecar::create_copy(&original).expect("copy");
    let mut harness = Harness::new();
    harness.open_folder(second.parent().expect("a folder"));
    harness.with_session(|session, cx| session.open_photo(copy.clone(), cx));
    harness.wait_until("the photo", frame_shown);

    // Another photo is selected than the copy that is open and will be deleted.
    harness.keys("g");
    harness.click("thumbnail:B.ARW");
    assert_eq!(selected(&mut harness), ["B.ARW"]);
    harness
        .cx
        .update_window(harness.window.into(), |_, window, cx| {
            window.dispatch_action(Box::new(actions::DeleteVirtualCopy), cx);
        })
        .expect("window is open");
    harness.cx.run_until_parked();
    harness.capture("delete-virtual-copy");
    let window = harness.window;
    let title = harness.cx.update(|cx| {
        let overlays = window.read(cx).expect("window is open").overlays();
        let question = overlays.read(cx).dialog::<crate::ui::confirm::Confirm>();
        question.map(|question| question.read(cx).title().to_owned())
    });
    assert_eq!(title.as_deref(), Some("Delete A.ARW, Copy 2?"));
}

#[test]
#[ignore = "requires a wgpu adapter and ROHDITOR_RAW"]
fn a_copy_of_the_open_photo_has_its_unsaved_edits() {
    let Some((first, _)) = scratch_photos("copy-unsaved") else {
        return;
    };
    let original = rohditor_sidecar::PhotoId::original(&first);
    let mut harness = Harness::new();
    harness.with_session(|session, cx| session.open_photo(original.clone(), cx));
    harness.wait_until("the photo", frame_shown);
    let copy = harness.with_session(|session, cx| {
        session.toggle_black_and_white(cx);
        assert!(session.document().is_some_and(|open| open.is_dirty()));
        session.create_copy(&original).expect("copy")
    });
    let recipe = rohditor_sidecar::load_recipe(&copy).expect("readable");
    let recipe = recipe.expect("the copy's edits");
    assert!(recipe.color.black_and_white.enabled);
}
