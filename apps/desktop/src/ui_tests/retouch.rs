//! The Retouch tool: placing, moving, changing and deleting spots on the photo.

use rohditor_edit::{RetouchMode, RetouchSpot};
use rohditor_engine::tools::ToolKind;

use super::*;

fn spots(harness: &mut Harness) -> Vec<RetouchSpot> {
    harness.with_session(|session, _| {
        let document = session.document().expect("a photo is open");
        document.edits.recipe().retouch.spots.clone()
    })
}

fn selected(harness: &mut Harness) -> Option<usize> {
    harness.with_session(|session, _| {
        let retouch = session.retouch().expect("the Retouch tool is active");
        retouch.selected()
    })
}

fn wait_for_spots(harness: &mut Harness, count: usize) {
    harness.wait_until("the spot with its source", |session| {
        session.document().is_some_and(|document| {
            document.edits.recipe().retouch.spots.len() == count && document.is_settled()
        })
    });
}

fn on_photo(harness: &mut Harness, x: f32, y: f32) -> Point<Pixels> {
    let photo = photo(harness);
    photo.origin + point(photo.size.width * x, photo.size.height * y)
}

fn click_photo(harness: &mut Harness, x: f32, y: f32) {
    let at = on_photo(harness, x, y);
    harness.press(at, 1);
    harness.release(at);
}

/// Of a photo that is shown as it was developed, uncropped and not turned.
#[track_caller]
fn assert_near(found: (f32, f32), expected: (f32, f32)) {
    let near = (found.0 - expected.0).abs() < 3.0e-3 && (found.1 - expected.1).abs() < 3.0e-3;
    assert!(near, "{found:?} is not {expected:?}");
}

fn target(spot: &RetouchSpot) -> (f32, f32) {
    (spot.points[0].x, spot.points[0].y)
}

fn source(spot: &RetouchSpot) -> (f32, f32) {
    let (x, y) = target(spot);
    (x + spot.source_offset.x, y + spot.source_offset.y)
}

#[test]
#[ignore = "requires a wgpu adapter and ROHDITOR_RAW"]
fn a_click_heals_a_spot_that_can_be_moved_changed_and_deleted() {
    let Some((mut harness, ..)) = opened("retouch-spot") else {
        return;
    };
    harness.keys("q");
    harness.find("retouch-panel");
    harness.capture("retouch-empty");

    click_photo(&mut harness, 0.4, 0.4);
    wait_for_spots(&mut harness, 1);
    let placed = spots(&mut harness).remove(0);
    assert_eq!(placed.mode, RetouchMode::Heal);
    assert_eq!(placed.points.len(), 1);
    assert_near(target(&placed), (0.4, 0.4));
    assert_ne!(source(&placed), target(&placed), "a source was chosen");
    assert_eq!(selected(&mut harness), Some(0));
    harness.capture("retouch-placed");

    // One undo step.
    harness.keys("secondary-z");
    assert_eq!(spots(&mut harness), []);
    harness.keys("secondary-shift-z");
    assert_eq!(spots(&mut harness), std::slice::from_ref(&placed));

    // The target moves, and the source stays.
    click_photo(&mut harness, 0.4, 0.4);
    drag(&mut harness, (0.4, 0.4), (0.5, 0.5), px(0.0));
    let moved = spots(&mut harness).remove(0);
    assert_near(target(&moved), (0.5, 0.5));
    assert_near(source(&moved), source(&placed));
    let from = source(&moved);
    drag(&mut harness, from, (0.7, 0.6), px(0.0));
    let last = spots(&mut harness).remove(0);
    assert_near(target(&last), (0.5, 0.5));
    assert_near(source(&last), (0.7, 0.6));
    harness.keys("secondary-z");
    assert_eq!(spots(&mut harness), [moved], "a drag is one step");

    harness.click("choice:retouch-mode:Clone");
    assert_eq!(spots(&mut harness)[0].mode, RetouchMode::Clone);
    harness.keys("delete");
    assert_eq!(spots(&mut harness), []);
    assert_eq!(selected(&mut harness), None);
    harness.keys("secondary-z");
    assert_eq!(spots(&mut harness).len(), 1);
}

#[test]
#[ignore = "requires a wgpu adapter and ROHDITOR_RAW"]
fn a_drag_paints_a_stroke_and_the_keys_are_for_the_next_spot() {
    let Some((mut harness, ..)) = opened("retouch-stroke") else {
        return;
    };
    harness.keys("q");
    harness.keys("] ]");
    drag(&mut harness, (0.3, 0.3), (0.5, 0.4), px(0.0));
    wait_for_spots(&mut harness, 1);
    let stroke = spots(&mut harness).remove(0);
    assert!(stroke.points.len() >= 2);
    assert!((stroke.radius - 0.02 * 1.15 * 1.15).abs() < 1e-5);
    assert_near(target(&stroke), (0.3, 0.3));
    harness.capture("retouch-stroke");

    // The keys leave the spot alone, and the sliders change the selected one.
    harness.keys("[");
    assert_eq!(spots(&mut harness), std::slice::from_ref(&stroke));
    assert_eq!(selected(&mut harness), None);
    click_photo(&mut harness, 0.4, 0.35);
    assert_eq!(selected(&mut harness), Some(0), "grabbed along the stroke");
    let slider = harness.find("adjustment:retouch-Opacity").center();
    harness.press(slider, 1);
    harness.drag_to(slider - point(px(40.0), px(0.0)));
    harness.release(slider - point(px(40.0), px(0.0)));
    let faded = spots(&mut harness).remove(0);
    assert!(faded.opacity < 1.0);
    assert_eq!(faded.points, stroke.points);
    harness.keys("secondary-z");
    assert_eq!(spots(&mut harness), [stroke], "a drag is one step");

    // Escape selects nothing, E is the Edit tool also while retouching.
    harness.keys("escape");
    assert_eq!(selected(&mut harness), None);
    harness.keys("e");
    let tool = harness.with_session(|session, _| session.tool().kind());
    assert_eq!(tool, ToolKind::Edit);
}
