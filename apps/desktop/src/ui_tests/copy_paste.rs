//! Copying settings, pasting them onto the selection and syncing the selection.

use super::*;

/// Drag the exposure slider to the right and return the exposure it ends at.
fn brighten(harness: &mut Harness) -> f32 {
    let start = harness.find(EXPOSURE).center();
    harness.press(start, 1);
    harness.drag_to(start + point(px(40.0), px(0.0)));
    harness.release(start + point(px(40.0), px(0.0)));
    harness.exposure()
}

/// The exposure in the photo's sidecar, which is `None` while it has none.
fn saved_exposure(photo: &Path) -> Option<f32> {
    let recipe = rohditor_sidecar::load_recipe(&rohditor_sidecar::PhotoId::original(photo))
        .ok()
        .flatten()?;
    Some(recipe.light.exposure_ev)
}

#[test]
#[ignore = "requires a wgpu adapter and ROHDITOR_RAW"]
fn settings_are_copied_pasted_and_synced() {
    let Some((mut harness, first, second)) = opened("copy-paste") else {
        return;
    };
    let brighter = brighten(&mut harness);
    assert!(brighter > 0.0);

    // Copy: the sections that describe a taste start out chosen.
    harness.keys("secondary-shift-c");
    harness.find("copy-form");
    harness.capture("copy-settings");
    harness.click("button:accept");
    assert_eq!(harness.lookup("copy-form"), None);

    // Paste onto the selection, which is a photo that is not open.
    harness.open_folder(first.parent().expect("a folder"));
    harness.click_secondary("file:B.ARW");
    harness.keys("secondary-shift-v");
    harness.wait_until("the sidecar of the second photo", |_| {
        saved_exposure(&second).is_some()
    });
    harness.draw();
    harness.find("paste-summary");
    harness.capture("paste-summary");
    assert_eq!(saved_exposure(&second), Some(brighter));
    harness.click("button:close");

    // Onto the open photo the paste is live and one undo step.
    harness.open(second.clone());
    harness.keys("secondary-shift-r");
    assert_eq!(harness.exposure(), 0.0);
    harness.keys("secondary-shift-v");
    assert_eq!(harness.exposure(), brighter);
    harness.keys("secondary-z");
    assert_eq!(harness.exposure(), 0.0);

    // Sync makes the other selected photos match the open one.
    harness.open(first.clone());
    let brightest = brighten(&mut harness);
    assert!(brightest > brighter);
    harness.click_secondary("file:B.ARW");
    harness.keys("secondary-shift-s");
    harness.find("copy-form");
    harness.click("button:accept");
    harness.wait_until("the second photo to match", |_| {
        saved_exposure(&second) == Some(brightest)
    });
}
