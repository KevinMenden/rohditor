//! Two photos chosen in the library, side by side.

use rohditor_engine::tools::ToolKind;
use rohditor_engine::view::{ComparisonMode, PhotoSide, ViewState};
use rohditor_sidecar::marks::{ColorLabel, PickFlag};

use super::files::{open_photo, scratch_tree, selected};
use super::rating::ratings;
use super::*;

fn candidate(harness: &mut Harness) -> Option<PathBuf> {
    harness.with_session(|session, _| session.candidate().map(|photo| photo.path.clone()))
}

fn mode(harness: &mut Harness) -> Option<ComparisonMode> {
    harness.with_session(|session, _| session.comparison().mode())
}

fn active_side(harness: &mut Harness) -> Option<PhotoSide> {
    harness.with_session(|session, _| session.active_side())
}

/// Compare the photos of these names, chosen in the gallery.
fn compare(harness: &mut Harness, folder: &Path, names: &[&str]) {
    harness.open_folder(folder);
    harness.keys("g");
    harness.click(&format!("thumbnail:{}", names[0]));
    for name in &names[1..] {
        harness.click_secondary(&format!("thumbnail:{name}"));
    }
    harness.keys("c");
    harness.draw();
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
    rohditor_sidecar::save_recipe(&rohditor_sidecar::PhotoId::original(&first), &recipe)
        .expect("the sidecar is written");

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

#[test]
#[ignore = "requires a wgpu adapter"]
fn marks_go_to_the_active_photo_and_a_marked_candidate_makes_way_for_the_next() {
    let trip = scratch_tree("pair-marks");
    let mut harness = Harness::new();
    compare(&mut harness, &trip, &["a.arw", "c.arw"]);
    let photo = |name: &str| Some(trip.join(name));

    // The open photo is active first, and stays when it is marked.
    assert_eq!(active_side(&mut harness), Some(PhotoSide::Open));
    harness.find("comparison-active:Open");
    harness.keys("3");
    assert_eq!(ratings(&mut harness, &trip), [0, 0, 3]);
    assert_eq!(candidate(&mut harness), photo("a.arw"));

    // A marked candidate makes way for the next photo, passing over the open one.
    harness.keys("s");
    harness.draw();
    harness.find("comparison-active:Candidate");
    harness.keys("4");
    assert_eq!(ratings(&mut harness, &trip), [4, 0, 3]);
    assert_eq!(candidate(&mut harness), photo("b.arw"));
    assert_eq!(active_side(&mut harness), Some(PhotoSide::Candidate));
    harness.keys("p 6");
    let library = harness.library.clone();
    let marks = harness
        .cx
        .update(|cx| {
            library
                .read(cx)
                .marks_of(&rohditor_sidecar::PhotoId::original(trip.join("b.arw")))
        })
        .expect("shown");
    assert_eq!(marks.flag, PickFlag::Picked);
    assert_eq!(marks.label, Some(ColorLabel::Red));
    assert_eq!(candidate(&mut harness), photo("b.arw"), "it is the last");

    // The status bar's stars are the active photo's.
    harness.draw();
    harness.click("star:editor:2");
    assert_eq!(ratings(&mut harness, &trip), [4, 2, 3]);
    harness.draw();
    harness.capture("photo-pair-marks");

    // A click on a photo makes it the active one.
    let [left, right] = in_both(&mut harness, Point::default());
    for (position, side) in [(right, PhotoSide::Open), (left, PhotoSide::Candidate)] {
        harness.press(position, 1);
        harness.release(position);
        assert_eq!(active_side(&mut harness), Some(side));
    }
    assert_eq!(open_photo(&mut harness), photo("c.arw"));
    harness.keys("c");
    assert_eq!(selected(&mut harness), ["b.arw", "c.arw"]);
}

#[test]
#[ignore = "requires a wgpu adapter"]
fn arrow_keys_step_the_candidate_through_the_folder_or_the_selection() {
    let trip = scratch_tree("pair-steps");
    for name in ["d.arw", "e.arw"] {
        std::fs::write(trip.join(name), b"not a photo").expect("scratch file");
    }
    let mut harness = Harness::new();
    let steps = |harness: &mut Harness, steps: &[(&str, &str)]| {
        for (key, expected) in steps {
            harness.keys(key);
            assert_eq!(candidate(harness), Some(trip.join(expected)), "after {key}");
            assert_eq!(open_photo(harness), Some(trip.join("b.arw")));
        }
    };

    // Two photos: through the folder, passing over the open one and stopping at the ends.
    compare(&mut harness, &trip, &["a.arw", "b.arw"]);
    steps(
        &mut harness,
        &[
            ("right", "c.arw"),
            ("right", "d.arw"),
            ("right", "e.arw"),
            ("right", "e.arw"),
            ("left", "d.arw"),
            ("left", "c.arw"),
            ("left", "a.arw"),
            ("left", "a.arw"),
        ],
    );
    harness.keys("c");

    // More than two: only through those, which are selected again afterwards.
    compare(&mut harness, &trip, &["a.arw", "b.arw", "e.arw"]);
    steps(
        &mut harness,
        &[
            ("right", "e.arw"),
            ("right", "e.arw"),
            ("left", "a.arw"),
            ("left", "a.arw"),
        ],
    );
    harness.keys("c");
    assert_eq!(selected(&mut harness), ["a.arw", "b.arw", "e.arw"]);
}

#[test]
#[ignore = "requires a wgpu adapter and ROHDITOR_RAW"]
fn unlinked_photos_zoom_and_pan_on_their_own() {
    let Some((first, _)) = scratch_photos("pair-unlinked") else {
        return;
    };
    let folder = first.parent().expect("a folder");
    std::fs::copy(&first, folder.join("C.ARW")).expect("photo is copied");
    let mut harness = Harness::new();
    compare(&mut harness, folder, &["A.ARW", "B.ARW"]);
    harness.wait_until("both photos", pair_shown);
    harness.draw();
    let edit = |harness: &mut Harness| {
        harness.with_session(|session, _| session.document().expect("open").preview.view)
    };
    let own = |harness: &mut Harness| -> Option<ViewState> {
        harness.with_session(|session, _| session.comparison().unlinked_view())
    };
    let [over_candidate, over_edit] = in_both(&mut harness, point(px(60.0), px(40.0)));
    let zoom_in = point(px(0.0), px(300.0));

    harness.keys("l");
    assert!(own(&mut harness).expect("unlinked").is_fit());
    harness.scroll(over_candidate, zoom_in);
    let zoomed = own(&mut harness).expect("unlinked");
    assert!(!zoomed.is_fit());
    assert!(edit(&mut harness).is_fit());
    let grab = over_candidate;
    harness.press(grab, 1);
    harness.drag_to(grab + point(px(50.0), px(30.0)));
    harness.release(grab + point(px(50.0), px(30.0)));
    let panned = own(&mut harness).expect("unlinked");
    assert_eq!(
        [0, 1].map(|axis| (panned.pan()[axis] - zoomed.pan()[axis]).round()),
        [50.0, 30.0],
        "it follows the pointer"
    );
    assert!(edit(&mut harness).is_fit());
    harness.draw();
    harness.capture("photo-pair-unlinked");

    // The next candidate is shown at the same place, still unlinked.
    harness.keys("right");
    harness.wait_until("the next candidate", pair_shown);
    harness.draw();
    assert_eq!(candidate(&mut harness), Some(folder.join("C.ARW")));
    assert_eq!(own(&mut harness), Some(panned));

    // Fit is about the active photo, which the press made the candidate.
    harness.scroll(over_edit, zoom_in);
    assert_eq!(own(&mut harness), Some(panned));
    harness.keys("secondary-0");
    assert!(own(&mut harness).expect("unlinked").is_fit());
    assert!(!edit(&mut harness).is_fit());

    harness.keys("l");
    assert_eq!(own(&mut harness), None);
    harness.keys("secondary-0");
    assert!(edit(&mut harness).is_fit());
}

/// How much detail there is around `center`: the mean difference between neighboring pixels.
fn sharpness(shot: &image::RgbaImage, center: Point<Pixels>) -> f64 {
    let scale = shot.width() as f32 / WINDOW.width.as_f32();
    let [cx, cy] = [center.x, center.y].map(|at| (at.as_f32() * scale) as u32);
    let green = |x: u32, y: u32| f64::from(shot.get_pixel(x, y)[1]);
    let mut sum = 0.0;
    for y in cy - 100..cy + 100 {
        for x in cx - 100..cx + 100 {
            sum += (green(x + 1, y) - green(x, y)).abs() + (green(x, y + 1) - green(x, y)).abs();
        }
    }
    sum / (200.0 * 200.0 * 2.0)
}

/// The candidate is shown at the source resolution, or fitted.
fn candidate_at_source_scale(session: &Session, expected: bool) -> bool {
    pair_shown(session)
        && session
            .document()
            .and_then(|document| document.comparison()?.preview().source)
            .is_some_and(|source| source.is_source_scale() == expected)
}

#[test]
#[ignore = "requires a wgpu adapter and ROHDITOR_RAW"]
fn both_photos_are_equally_sharp_at_source_scale() {
    let Some((first, _)) = scratch_photos("pair-sharp") else {
        return;
    };
    let folder = first.parent().expect("a folder");
    std::fs::copy(&first, folder.join("C.ARW")).expect("photo is copied");
    let mut harness = Harness::new();
    compare(&mut harness, folder, &["A.ARW", "B.ARW"]);
    harness.wait_until("both photos", pair_shown);
    let own = |harness: &mut Harness| {
        harness.with_session(|session, _| session.comparison().unlinked_view())
    };
    let equally_sharp = |harness: &mut Harness, name: &str| {
        harness.draw();
        let shot = harness.capture(name);
        let [left, right] =
            in_both(harness, Point::default()).map(|center| sharpness(&shot, center));
        eprintln!("{name}: sharpness {left:.2} left, {right:.2} right");
        assert!(
            (left / right - 1.0).abs() < 0.05,
            "{left} left, {right} right"
        );
        right
    };

    // Linked, both are rendered at the source resolution.
    harness.keys("secondary-1");
    harness.wait_until("both at 1:1", |session| {
        candidate_at_source_scale(session, true)
    });
    let sharp = equally_sharp(&mut harness, "photo-pair-1to1");

    // So is the next candidate.
    harness.keys("right");
    harness.wait_until("the next candidate at 1:1", |session| {
        candidate_at_source_scale(session, true)
    });
    assert_eq!(candidate(&mut harness), Some(folder.join("C.ARW")));
    equally_sharp(&mut harness, "photo-pair-1to1-next");

    // Unlinked, the candidate alone is fitted, and goes back to 100%.
    harness.keys("l s secondary-0");
    harness.wait_until("the fitted candidate", |session| {
        candidate_at_source_scale(session, false)
    });
    assert!(own(&mut harness).expect("unlinked").is_fit());
    harness.keys("secondary-1");
    assert!(own(&mut harness).expect("unlinked").is_fit(), "not yet");
    harness.wait_until("the candidate at 1:1", |session| {
        candidate_at_source_scale(session, true)
    });
    assert!(own(&mut harness).expect("unlinked").is_actual_size());
    assert_eq!(zoom_label(&mut harness), "100%");
    let again = equally_sharp(&mut harness, "photo-pair-1to1-unlinked");
    assert_eq!(again, sharp, "the open photo stayed");

    // Linked again, it leaves 1:1 with the open photo.
    harness.keys("l s secondary-0");
    harness.wait_until("both fitted", |session| {
        candidate_at_source_scale(session, false)
    });
}
