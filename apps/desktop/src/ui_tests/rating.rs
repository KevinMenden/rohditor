//! Rating by clicking stars: the editor's control and those on the thumbnails.

use super::files::{open_photo, scratch_tree, selected};
use super::*;

/// The stars of `a.arw`, `b.arw` and `c.arw`.
pub(super) fn ratings(harness: &mut Harness, folder: &Path) -> [u8; 3] {
    let library = harness.library.clone();
    ["a.arw", "b.arw", "c.arw"].map(|name| {
        let photo = rohditor_catalog::PhotoId::original(folder.join(name));
        harness.cx.update(|cx| {
            let marks = library.read(cx).marks_of(&photo);
            marks.expect("shown").rating
        })
    })
}

/// Put the pointer on the thumbnail of `name`, whose stars then show.
fn hover_thumbnail(harness: &mut Harness, name: &str) {
    let position = harness.find(&format!("thumbnail:{name}")).center();
    harness.hover(position);
    harness.draw();
}

fn click_thumbnail_star(harness: &mut Harness, name: &str, star: u8) {
    hover_thumbnail(harness, name);
    harness.click(&format!("star:{name}:{star}"));
    harness.draw();
}

fn click_editor_star(harness: &mut Harness, star: u8) {
    harness.click(&format!("star:editor:{star}"));
    harness.draw();
}

/// The default settings, under which a rating by key moves on to the next photo.
fn shown_folder(name: &str) -> (Harness, PathBuf) {
    let trip = scratch_tree(name);
    let mut harness = Harness::new();
    harness.open_folder(&trip);
    assert!(harness.with_session(|session, _| session.settings().auto_advance()));
    (harness, trip)
}

#[test]
#[ignore = "requires a wgpu adapter"]
fn the_editors_stars_rate_the_open_photo_without_advancing() {
    let (mut harness, trip) = shown_folder("rating-editor");
    assert_eq!(harness.lookup("rating"), None, "no photo is open");
    harness.click("thumbnail:a.arw");
    harness.find("rating");

    for (star, rating) in [(3, 3), (5, 5), (5, 0), (4, 4)] {
        click_editor_star(&mut harness, star);
        assert_eq!(ratings(&mut harness, &trip), [rating, 0, 0]);
        assert_eq!(open_photo(&mut harness), Some(trip.join("a.arw")));
    }
    harness.capture("rating-editor");
}

#[test]
#[ignore = "requires a wgpu adapter"]
fn the_editors_stars_rate_the_selection_only_when_the_open_photo_is_in_it() {
    let (mut harness, trip) = shown_folder("rating-selection");
    harness.click("thumbnail:a.arw");
    harness.click_secondary("thumbnail:b.arw");
    assert_eq!(selected(&mut harness), ["a.arw", "b.arw"]);
    click_editor_star(&mut harness, 3);
    assert_eq!(ratings(&mut harness, &trip), [3, 3, 0]);
    click_editor_star(&mut harness, 3);
    assert_eq!(ratings(&mut harness, &trip), [0, 0, 0]);

    // Without the open photo in the selection.
    harness.click_secondary("thumbnail:a.arw");
    assert_eq!(selected(&mut harness), ["b.arw"]);
    assert_eq!(open_photo(&mut harness), Some(trip.join("a.arw")));
    click_editor_star(&mut harness, 2);
    assert_eq!(ratings(&mut harness, &trip), [2, 0, 0]);
    assert_eq!(selected(&mut harness), ["b.arw"]);
}

#[test]
#[ignore = "requires a wgpu adapter"]
fn filmstrip_stars_rate_without_selecting_or_opening() {
    let (mut harness, trip) = shown_folder("rating-filmstrip");
    harness.click("thumbnail:a.arw");

    // A photo outside the selection is rated alone.
    click_thumbnail_star(&mut harness, "c.arw", 4);
    assert_eq!(ratings(&mut harness, &trip), [0, 0, 4]);
    assert_eq!(selected(&mut harness), ["a.arw"]);
    assert_eq!(open_photo(&mut harness), Some(trip.join("a.arw")));

    // A selected one takes the rest of the selection with it.
    harness.click_secondary("thumbnail:b.arw");
    click_thumbnail_star(&mut harness, "b.arw", 2);
    assert_eq!(ratings(&mut harness, &trip), [2, 2, 4]);
    assert_eq!(selected(&mut harness), ["a.arw", "b.arw"]);
    // With a flag and a label too, the filled stars are where they were without the pointer.
    harness.keys("p 6");
    hover_thumbnail(&mut harness, "b.arw");
    harness.capture("rating-filmstrip-hover");
    let away = harness.find("filmstrip").origin - point(px(0.0), px(100.0));
    harness.hover(away);
    harness.draw();
    harness.capture("rating-filmstrip-resting");
    click_thumbnail_star(&mut harness, "b.arw", 2);
    assert_eq!(ratings(&mut harness, &trip), [0, 0, 4]);
    assert_eq!(selected(&mut harness), ["a.arw", "b.arw"]);
    assert_eq!(open_photo(&mut harness), Some(trip.join("a.arw")));

    // Without the pointer over the thumbnail there is nothing to click: the press selects.
    let star = harness.find("star:c.arw:1").center();
    harness.hover(away);
    harness.draw();
    harness.press(star, 1);
    harness.release(star);
    assert_eq!(ratings(&mut harness, &trip), [0, 0, 4]);
    assert_eq!(selected(&mut harness), ["c.arw"]);
}

#[test]
#[ignore = "requires a wgpu adapter"]
fn gallery_stars_rate_without_selecting_or_opening() {
    let (mut harness, trip) = shown_folder("rating-gallery");
    harness.keys("g");
    harness.click("thumbnail:a.arw");

    click_thumbnail_star(&mut harness, "b.arw", 5);
    assert_eq!(ratings(&mut harness, &trip), [0, 5, 0]);
    assert_eq!(selected(&mut harness), ["a.arw"]);
    harness.capture("rating-gallery-hover");

    // A double click rates and takes the rating back, and does not open the photo.
    hover_thumbnail(&mut harness, "c.arw");
    let star = harness.find("star:c.arw:3").center();
    for click_count in [1, 2] {
        harness.press(star, click_count);
        harness.release(star);
        harness.draw();
    }
    assert_eq!(ratings(&mut harness, &trip), [0, 5, 0]);
    assert_eq!(selected(&mut harness), ["a.arw"]);
    harness.find("gallery");
    assert_eq!(open_photo(&mut harness), None);
}
