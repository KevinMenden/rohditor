//! Merging the selected photos, from the menu to the merged photo.

use super::files::{open_photo, scratch_tree};
use super::*;

/// Opens the merge dialog on `first` and `second` from the gallery, and waits for its check.
fn open_dialog(harness: &mut Harness, folder: &Path, first: &str, second: &str) {
    harness.open_folder(folder);
    harness.keys("g");
    harness.click(&format!("thumbnail:{first}"));
    harness.click_secondary(&format!("thumbnail:{second}"));
    harness.right_click(&format!("thumbnail:{second}"));
    harness.click("menu:Merge Photos…");
    harness.find("merge-dialog");
}

#[test]
#[ignore = "requires a wgpu adapter"]
fn photos_that_cannot_be_merged_are_refused_with_the_reason() {
    let trip = scratch_tree("merge-refused");
    let mut harness = Harness::new();
    open_dialog(&mut harness, &trip, "a.arw", "c.arw");
    harness.cx.run_until_parked();

    // Neither file is a photo.
    harness.find("merge-check");
    assert_eq!(harness.lookup("button:accept"), None);
    harness.keys("enter");
    assert!(harness.with_session(|session, _| session.merge().is_none()));
    harness.capture("merge-photos-refused");
    harness.click("button:cancel");
    assert_eq!(harness.lookup("merge-dialog"), None);
}

#[test]
#[ignore = "requires a wgpu adapter"]
fn one_photo_is_not_enough_to_merge() {
    let trip = scratch_tree("merge-one");
    let mut harness = Harness::new();
    harness.open_folder(&trip);
    harness.keys("g");
    harness.click("thumbnail:a.arw");
    harness.right_click("thumbnail:a.arw");
    harness.find("menu:Export Selection…");
    assert_eq!(harness.lookup("menu:Merge Photos…"), None);
}

#[test]
#[ignore = "requires a wgpu adapter and ROHDITOR_RAW"]
fn the_merged_photo_has_the_latest_edits_of_the_base_and_opens_from_the_notification() {
    let Some((mut harness, first, _)) = opened("merge") else {
        return;
    };
    let start = harness.find(EXPOSURE).center();
    harness.press(start, 1);
    harness.drag_to(start + point(px(40.0), px(0.0)));
    harness.release(start + point(px(40.0), px(0.0)));
    let exposure = harness.exposure();
    assert_ne!(exposure, 0.0);

    let folder = first.parent().expect("a folder").to_owned();
    open_dialog(&mut harness, &folder, "A.ARW", "B.ARW");
    harness.cx.run_until_parked();
    harness.find("choice:merge-base:Sharpest");
    harness.click("choice:merge-base:A.ARW");
    harness.click("choice:merge-strength:High");
    harness.capture("merge-photos-dialog");
    harness.click("button:accept");
    harness.find("merge-status");
    harness.capture("merge-photos-running");
    harness.wait_until("the merge to end", |session| session.merge().is_none());

    let merged = folder.join("A-merged.dng");
    assert!(merged.exists());
    let library = merged.clone();
    harness.wait_for_library("the merged photo in the library", |shown| {
        shown
            .position(&rohditor_sidecar::PhotoId::original(&library))
            .is_some()
    });
    harness.find("thumbnail:A-merged.dng");
    harness.capture("merge-photos-done");

    harness.click("button:toast-action");
    assert_eq!(open_photo(&mut harness), Some(merged));
    harness.wait_until("the merged photo to be developed", |session| {
        session.display().is_some_and(Display::is_developed) && session.preview_settled()
    });
    assert_eq!(harness.exposure(), exposure);
    harness.capture("merge-photos-opened");
}

#[test]
#[ignore = "requires a wgpu adapter and ROHDITOR_RAW"]
fn a_cancelled_merge_leaves_no_file() {
    let Some((first, _)) = scratch_photos("merge-cancel") else {
        return;
    };
    let folder = first.parent().expect("a folder").to_owned();
    let mut harness = Harness::new();
    open_dialog(&mut harness, &folder, "A.ARW", "B.ARW");
    harness.cx.run_until_parked();
    harness.click("button:accept");
    harness.click("button:cancel-merge");
    harness.wait_until("the merge to end", |session| session.merge().is_none());
    harness.draw();
    assert_eq!(harness.lookup("merge-status"), None);
    assert_eq!(harness.lookup("toast"), None);
    assert!(!folder.join("A-merged.dng").exists());
}
