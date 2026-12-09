//! The batch export dialog, with files that are not photos: every one of them fails, which
//! shows the whole way from the dialog to the result.

use super::files::scratch_tree;
use super::*;

#[test]
#[ignore = "requires a wgpu adapter"]
fn a_selection_is_exported_from_the_menu_and_the_result_is_shown() {
    let trip = scratch_tree("batch-export");
    let mut harness = Harness::new();
    harness.open_folder(&trip);

    harness.click_with("file:a.arw", Modifiers::secondary_key());
    harness.click_with("file:c.arw", Modifiers::secondary_key());
    harness.right_click("file:c.arw");
    harness.click("menu:Export Selection…");
    harness.find("export-dialog");

    // The dialog asks for where the files go and what they are called, and shows the first name.
    harness.find("batch-folder");
    harness.find("batch-template");
    harness.find("batch-example");
    harness.click("choice:collision:Rename");
    harness.click("choice:format:PNG");
    harness.capture("batch-export-dialog");

    harness.click("button:accept");
    harness.wait_until("the batch to end", |session| session.batch().is_none());
    harness.draw();

    // Neither file is a photo, so both fail, with the reason.
    harness.find("batch-summary");
    harness.find("batch-failures");
    harness.capture("batch-export-summary");
    harness.click("button:close");
    assert_eq!(harness.lookup("batch-summary"), None);
    assert!(!trip.join("a-edited.png").exists());

    // The choices are remembered for the next batch.
    harness.keys("secondary-shift-e");
    harness.find("export-dialog");
    harness.find("choice:format:PNG");
    harness.keys("escape");
}
