//! Snapshots of the photo's edit.

use super::presets::type_text;
use super::*;

/// Drags the exposure to the right by `pixels`.
fn expose(harness: &mut Harness, pixels: f32) -> f32 {
    let start = harness.find(EXPOSURE).center();
    harness.press(start, 1);
    harness.drag_to(start + point(px(pixels), px(0.0)));
    harness.release(start + point(px(pixels), px(0.0)));
    harness.exposure()
}

#[test]
#[ignore = "requires a wgpu adapter and ROHDITOR_RAW"]
fn snapshots_are_saved_applied_and_managed() {
    let window = size(px(1440.0), px(1900.0));
    let Some((mut harness, first, second)) = opened_in(window, "snapshots") else {
        return;
    };
    let bright = expose(&mut harness, 40.0);
    assert!(bright > 0.0);

    // A name is suggested, and one is needed.
    harness.click("button:new-snapshot");
    harness.keys("backspace enter");
    harness.find("name-error");
    type_text(&mut harness, "bright");
    harness.capture("snapshot-form");
    harness.keys("enter");
    harness.draw();
    harness.find("snapshot:bright");

    // Applying is one undo step.
    let brighter = expose(&mut harness, 40.0);
    assert!(brighter > bright);
    harness.click("button:new-snapshot");
    harness.keys("enter");
    harness.draw();
    harness.click("snapshot:bright");
    assert_eq!(harness.exposure(), bright);
    harness.keys("secondary-z");
    assert_eq!(harness.exposure(), brighter);

    // They are there when the photo is opened again.
    harness.open(second);
    harness.draw();
    assert_eq!(harness.lookup("snapshot:bright"), None);
    harness.open(first);
    harness.draw();
    harness.click("snapshot:bright");
    assert_eq!(harness.exposure(), bright);
    harness.wait_until("the preview", settled);
    harness.capture("snapshots");

    harness.right_click("snapshot:bright");
    harness.capture("snapshot-menu");
    harness.click("menu:Rename…");
    type_text(&mut harness, "lighter");
    harness.keys("enter");
    harness.draw();

    harness.click("snapshot:Snapshot 2");
    assert_eq!(harness.exposure(), brighter);
    harness.right_click("snapshot:lighter");
    harness.click("menu:Update with Current Edit…");
    harness.click("button:accept");
    harness.keys("secondary-z");
    assert_eq!(harness.exposure(), bright);
    harness.click("snapshot:lighter");
    assert_eq!(harness.exposure(), brighter, "it holds the later edit now");

    harness.right_click("snapshot:lighter");
    harness.click("menu:Delete…");
    harness.click("button:accept");
    assert_eq!(harness.lookup("snapshot:lighter"), None);
    harness.find("snapshot:Snapshot 2");
    assert_eq!(harness.exposure(), brighter);
}
