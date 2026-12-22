//! Two photos chosen in the library, side by side.

use rohditor_engine::tools::ToolKind;
use rohditor_engine::view::ComparisonMode;

use super::files::{open_photo, scratch_tree, selected};
use super::*;

fn candidate(harness: &mut Harness) -> Option<PathBuf> {
    harness.with_session(|session, _| session.candidate().map(|photo| photo.path.clone()))
}

fn mode(harness: &mut Harness) -> Option<ComparisonMode> {
    harness.with_session(|session, _| session.comparison().mode())
}

/// Both photos are developed and shown, and nothing is rendering any more.
fn pair_shown(session: &Session) -> bool {
    settled(session)
        && session.preview_settled()
        && session.candidate().is_some()
        && session.before_display().is_some()
}

/// The points `offset` from the centers of the left and the right half of the viewport.
fn in_both(harness: &mut Harness, offset: Point<Pixels>) -> [Point<Pixels>; 2] {
    let viewport = harness.find("viewport");
    let quarter = point(viewport.size.width / 4.0, px(0.0));
    [
        viewport.center() - quarter + offset,
        viewport.center() + quarter + offset,
    ]
}

#[test]
#[ignore = "requires a wgpu adapter"]
fn c_compares_the_two_selected_photos_and_returns_to_the_gallery() {
    let trip = scratch_tree("pair");
    let mut harness = Harness::new();
    harness.open_folder(&trip);
    harness.keys("g");

    // One photo is no pair, and C does not crop here.
    harness.click("thumbnail:a.arw");
    harness.keys("c");
    harness.find("gallery");
    assert_eq!(candidate(&mut harness), None);
    assert_eq!(
        harness.with_session(|session, _| session.tool().kind()),
        ToolKind::Edit
    );

    // Two are shown in their order, whichever was clicked first.
    harness.click("thumbnail:c.arw");
    harness.click_secondary("thumbnail:a.arw");
    harness.keys("c");
    assert_eq!(harness.lookup("gallery"), None);
    assert_eq!(candidate(&mut harness), Some(trip.join("a.arw")));
    assert_eq!(open_photo(&mut harness), Some(trip.join("c.arw")));
    assert_eq!(mode(&mut harness), Some(ComparisonMode::SideBySide));
    let left = harness.find("comparison-label:Candidate");
    let right = harness.find("comparison-label:Open");
    assert!(left.right() < right.left());

    // C leaves for the gallery, with the pair still selected; so does G.
    harness.keys("c");
    harness.find("gallery");
    assert_eq!(candidate(&mut harness), None);
    assert_eq!(mode(&mut harness), None);
    assert_eq!(selected(&mut harness), ["a.arw", "c.arw"]);
    harness.keys("c g");
    harness.find("gallery");
    assert_eq!(candidate(&mut harness), None);

    // A pair with the open photo keeps it open. Opening another photo ends the comparison.
    harness.click("thumbnail:c.arw");
    harness.click_secondary("thumbnail:b.arw");
    harness.keys("c");
    assert_eq!(open_photo(&mut harness), Some(trip.join("c.arw")));
    assert_eq!(candidate(&mut harness), Some(trip.join("b.arw")));
    harness.click("photo-tab:c.arw");
    assert!(candidate(&mut harness).is_some(), "it is open already");
    let other = trip.join("a.arw");
    harness.with_session(|session, cx| session.open_file(other, cx));
    assert_eq!(candidate(&mut harness), None);
    assert_eq!(mode(&mut harness), None);
}

#[test]
#[ignore = "requires a wgpu adapter and ROHDITOR_RAW"]
fn two_photos_are_shown_with_their_edits_and_linked_zoom_and_pan() {
    let Some((first, second)) = scratch_photos("pair") else {
        return;
    };
    // The candidate has edits of its own.
    let mut recipe = rohditor_core::default_recipe(None);
    recipe.light.exposure_ev = 2.0;
    persistence::save_recipe(&first, &recipe).expect("the sidecar is written");

    let mut harness = Harness::new();
    harness.open_folder(first.parent().expect("a folder"));
    harness.keys("g");
    harness.click("thumbnail:A.ARW");
    harness.click_secondary("thumbnail:B.ARW");
    harness.keys("c");
    assert_eq!(open_photo(&mut harness), Some(second));
    harness.wait_until("both photos", pair_shown);
    let shot = harness.capture("photo-pair");
    let [left, right] = in_both(&mut harness, Point::default());
    assert!(
        brightness(&shot, right) + 20.0 < brightness(&shot, left),
        "the candidate is shown with its exposure"
    );

    // With the same exposure both sides look the same, wherever they are zoomed and panned to
    // from either side.
    let row = harness.find(EXPOSURE);
    let value = point(row.right() - px(20.0), row.center().y);
    harness.press(value, 1);
    harness.release(value);
    harness.keys("2 enter");
    harness.wait_until("the edited preview", pair_shown);
    let fitted = harness.capture("photo-pair-same");
    let around = point(px(60.0), px(40.0));
    let spots = [Point::default(), around, -around];
    let same = |harness: &mut Harness, shot: &image::RgbaImage| {
        for spot in spots {
            let [left, right] = in_both(harness, spot);
            let (left, right) = (brightness(shot, left), brightness(shot, right));
            assert!((left - right).abs() < 6.0, "{left} left, {right} right");
        }
    };
    same(&mut harness, &fitted);

    let [over_candidate, over_edit] = in_both(&mut harness, around);
    harness.scroll(over_candidate, point(px(0.0), px(300.0)));
    let zoomed = harness.capture("photo-pair-zoomed");
    same(&mut harness, &zoomed);
    let view = |harness: &mut Harness| {
        harness.with_session(|session, _| session.document().expect("open").preview.view)
    };
    let before = view(&mut harness);
    assert!(!before.is_fit());

    for grab in [over_candidate, over_edit] {
        let before = view(&mut harness);
        harness.press(grab, 1);
        harness.drag_to(grab + point(px(50.0), px(30.0)));
        harness.release(grab + point(px(50.0), px(30.0)));
        assert_ne!(view(&mut harness).pan(), before.pan());
        let panned = harness.capture("photo-pair-panned");
        same(&mut harness, &panned);
    }

    // The before takes the candidate's place, and frees it.
    harness.keys("y");
    assert_eq!(candidate(&mut harness), None);
    assert_eq!(mode(&mut harness), Some(ComparisonMode::Split));

    // In the editor C is the crop tool.
    harness.keys("c");
    assert_eq!(
        harness.with_session(|session, _| session.tool().kind()),
        ToolKind::Crop
    );
}
