//! The choice between color and black and white, and the mixer of the latter.

use super::color::{drag, opened_tall, press_photo, recipe};
use super::*;

const COLOR: &str = "choice:color-mode:Color";
const BLACK_AND_WHITE: &str = "choice:color-mode:Black & white";
const BLUE: &str = "adjustment:BlackAndWhiteMix(5)";

#[test]
#[ignore = "requires a wgpu adapter and ROHDITOR_RAW"]
fn black_and_white_swaps_the_color_controls_and_back() {
    let Some(mut harness) = opened_tall("black-and-white") else {
        return;
    };
    drag(&mut harness, "adjustment:Vibrance", 20.0, 0.0);
    harness.wait_until("the edited preview", settled);
    harness.capture("color-mode");
    let in_color = recipe(&mut harness);
    assert_eq!(harness.lookup("section:BlackAndWhite"), None);

    harness.click(BLACK_AND_WHITE);
    let switched = recipe(&mut harness);
    assert!(switched.color.black_and_white.enabled);
    for gone in [
        "section:Saturation",
        "section:ColorMixer",
        "adjustment:Vibrance",
    ] {
        assert_eq!(harness.lookup(gone), None, "{gone}");
    }
    harness.find("section:WhiteBalance");
    harness.find("section:ColorGrading");
    assert_eq!(harness.lookup("changed:BlackAndWhite"), None);

    // A drag is one undo step, and so is the switch.
    drag(&mut harness, BLUE, -60.0, 0.0);
    harness.wait_until("the edited preview", settled);
    harness.capture("black-and-white-mode");
    assert!(recipe(&mut harness).color.black_and_white.mixer[5] < -0.1);
    harness.find("changed:BlackAndWhite");
    harness.keys("secondary-z");
    assert_eq!(recipe(&mut harness), switched);
    harness.keys("secondary-z");
    assert_eq!(recipe(&mut harness), in_color);
    harness.keys("secondary-shift-z secondary-shift-z");
    let mixed = recipe(&mut harness);

    // Color gets its amounts back, and the mixer keeps its own.
    harness.click(COLOR);
    assert_eq!(recipe(&mut harness).color.vibrance, in_color.color.vibrance);
    harness.find("changed:Saturation");
    assert_eq!(harness.lookup(BLUE), None);
    harness.keys("v");
    assert_eq!(recipe(&mut harness), mixed);

    // The gallery does not show which photo is open.
    harness.keys("g v e");
    assert_eq!(recipe(&mut harness), mixed);

    // The section's reset is for its mixer.
    harness.click("button:reset-BlackAndWhite");
    assert_eq!(recipe(&mut harness), switched);
}

#[test]
#[ignore = "requires a wgpu adapter and ROHDITOR_RAW"]
fn the_filter_and_the_search_follow_the_color_mode() {
    let Some(mut harness) = opened_tall("black-and-white-filter") else {
        return;
    };
    drag(&mut harness, "adjustment:Vibrance", 20.0, 0.0);
    harness.click("toggle:edited-only");
    assert_eq!(harness.lookup(BLACK_AND_WHITE), None);
    harness.keys("v");
    // What the mode replaces is left out although it is edited.
    harness.find(BLACK_AND_WHITE);
    assert_eq!(harness.lookup("section:Saturation"), None);
    assert_eq!(harness.lookup("section:BlackAndWhite"), None);
    harness.click("toggle:edited-only");
    drag(&mut harness, BLUE, 40.0, 0.0);
    harness.click("toggle:edited-only");
    harness.find(BLUE);
    assert_eq!(harness.lookup("adjustment:BlackAndWhiteMix(0)"), None);
    harness.click("toggle:edited-only");

    harness.keys("secondary-f b l a c k space a n d space w h i t e");
    harness.find(COLOR);
    harness.keys("escape secondary-f v i b r a n c e");
    harness.find("adjustment:Vibrance");
    assert_eq!(harness.lookup(BLUE), None);
    assert_eq!(harness.lookup(COLOR), None);
}

#[test]
#[ignore = "requires a wgpu adapter and ROHDITOR_RAW"]
fn a_picked_color_leads_to_the_black_and_white_mixer() {
    let Some(mut harness) = opened_tall("black-and-white-pick") else {
        return;
    };
    harness.keys("v");
    harness.wait_until("the black and white preview", settled);
    let original = recipe(&mut harness);
    // What would hide the result is reset.
    harness.click("section:BlackAndWhite");
    assert_eq!(harness.lookup(BLUE), None);
    harness.with_session(|session, cx| {
        session.toggle_picker(rohditor_engine::tools::Picker::ColorMixer, cx);
    });
    press_photo(&mut harness, 0.25, 0.5);
    harness.wait_until("the sample", |session| {
        session.document().is_some_and(|d| !d.is_picking())
    });
    harness.draw();
    harness.find(BLUE);
    assert_eq!(recipe(&mut harness), original, "a pick only selects");
    // The color's slider has the focus.
    harness.keys("right");
    let mixer = recipe(&mut harness).color.black_and_white.mixer;
    assert_eq!(mixer.iter().filter(|amount| **amount > 0.0).count(), 1);
}
