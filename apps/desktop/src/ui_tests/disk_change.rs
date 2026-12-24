//! An edit that somebody else, such as a cloud drive, changes in the open photo's sidecar.

use rohditor_sidecar::{CHANGED_EDIT_NAME, PhotoId, load_recipe, save_recipe};

use super::*;

/// Changes the exposure in the sidecar of `photo` as another program would.
fn change_on_disk(photo: &PhotoId, exposure_ev: f32) {
    let mut recipe = load_recipe(photo)
        .expect("the sidecar loads")
        .expect("the photo was edited");
    recipe.light.exposure_ev = exposure_ev;
    save_recipe(photo, &recipe).expect("the sidecar is written");
}

fn saved(session: &Session) -> bool {
    let document = session.document().expect("a photo is open");
    !document.is_dirty()
}

#[test]
#[ignore = "requires a wgpu adapter and ROHDITOR_RAW"]
fn an_edit_changed_on_disk_is_loaded_or_kept_as_a_snapshot() {
    let window = size(px(1440.0), px(1900.0));
    let Some((mut harness, first, _)) = opened_in(window, "disk-change") else {
        return;
    };
    let photo = PhotoId::original(&first);
    let start = harness.find(EXPOSURE).center();
    harness.press(start, 1);
    harness.drag_to(start + point(px(20.0), px(0.0)));
    harness.release(start + point(px(20.0), px(0.0)));
    let mine = harness.exposure();
    harness.keys("secondary-s");
    harness.wait_until("the save", saved);
    assert_eq!(harness.lookup("toast"), None, "its own save is no news");

    // Without unsaved edits the other one is loaded, as one undo step.
    change_on_disk(&photo, 1.5);
    let exposure = |session: &Session| {
        let document = session.document().expect("a photo is open");
        document.edits.recipe().light.exposure_ev
    };
    harness.wait_until("the changed edit", |session| exposure(session) == 1.5);
    harness.wait_until("the preview", Session::preview_settled);
    harness.find("toast");
    harness.capture("disk-change-loaded");
    harness.click("button:dismiss-toast");
    harness.keys("secondary-z");
    assert_eq!(harness.exposure(), mine);

    // With unsaved ones they win, and the other one is a snapshot.
    change_on_disk(&photo, -1.0);
    harness.keys("secondary-s");
    harness.wait_until("the save", saved);
    harness.draw();
    assert_eq!(harness.exposure(), mine);
    harness.find("toast");
    harness.click("section:Snapshots");
    harness.find(&format!("snapshot:{CHANGED_EDIT_NAME}"));
    harness.wait_until("the preview", Session::preview_settled);
    harness.capture("disk-change-kept");
}

#[test]
#[ignore = "requires a wgpu adapter and ROHDITOR_RAW"]
fn a_damaged_edit_is_kept_as_a_file_once_the_photo_is_changed() {
    let window = size(px(1440.0), px(1900.0));
    let Some((mut harness, _, second)) = opened_in(window, "damaged-edit") else {
        return;
    };
    let photo = PhotoId::original(&second);
    let sidecar = photo.sidecar_path().expect("a sidecar path");
    let kept = second.with_file_name("B.ARW.rohdit.unreadable");
    let damaged = br#"{"format_version": 1, "recipe": {"schema"#;
    std::fs::write(&sidecar, damaged).expect("the damaged sidecar");

    harness.open(second);
    harness.capture("damaged-edit-warning");
    assert!(!kept.exists(), "nothing was changed yet");
    let start = harness.find(EXPOSURE).center();
    harness.press(start, 1);
    harness.drag_to(start + point(px(20.0), px(0.0)));
    harness.release(start + point(px(20.0), px(0.0)));
    harness.keys("secondary-s");
    harness.wait_until("the save", saved);
    assert_eq!(std::fs::read(&kept).expect("the copy"), damaged);
    let recipe = load_recipe(&photo).expect("the new sidecar loads");
    assert_eq!(
        recipe.expect("an edit").light.exposure_ev,
        harness.exposure()
    );
}
