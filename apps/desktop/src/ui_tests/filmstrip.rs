//! The filmstrip, most of it with files that are not photos.

use super::files::{open_photo, scratch_tree, selected};
use super::*;

/// A folder of many files.
pub(super) fn scratch_many(name: &str, count: usize) -> PathBuf {
    let folder = std::env::temp_dir().join(format!("rohditor-desktop-filmstrip-{name}"));
    drop(std::fs::remove_dir_all(&folder));
    std::fs::create_dir_all(&folder).expect("scratch folder");
    for index in 0..count {
        std::fs::write(folder.join(format!("{index}.arw")), b"not a photo").expect("file");
    }
    folder
}

fn thumbnails(harness: &mut Harness) -> usize {
    let visible = harness.visible();
    let is_thumbnail = |(name, _): &&(String, Bounds<Pixels>)| name.starts_with("thumbnail:");
    visible.iter().filter(is_thumbnail).count()
}

/// Whether the whole thumbnail is inside the strip.
fn in_view(harness: &mut Harness, name: &str) -> bool {
    let strip = harness.find("filmstrip");
    harness.lookup(name).is_some_and(|thumbnail| {
        thumbnail.left() >= strip.left() && thumbnail.right() <= strip.right()
    })
}

#[test]
#[ignore = "requires a wgpu adapter"]
fn the_filmstrip_is_shown_until_toggled_and_stepping_works_without_it() {
    let trip = scratch_tree("filmstrip-toggle");
    let mut harness = Harness::new();
    harness.open_folder(&trip);
    for name in ["a", "b", "c"] {
        harness.find(&format!("thumbnail:{name}.arw"));
    }
    harness.keys("right right");
    assert_eq!(open_photo(&mut harness), Some(trip.join("b.arw")));
    harness.click("thumbnail:a.arw");
    assert_eq!(open_photo(&mut harness), Some(trip.join("a.arw")));
    // The click left the focus where it was.
    harness.keys("right");
    assert_eq!(open_photo(&mut harness), Some(trip.join("b.arw")));

    harness.keys("secondary-j");
    assert_eq!(harness.lookup("filmstrip"), None);
    harness.keys("right");
    assert_eq!(open_photo(&mut harness), Some(trip.join("c.arw")));

    harness.click("button:toggle-filmstrip");
    harness.find("filmstrip");
    harness.click("button:close-filmstrip");
    assert_eq!(harness.lookup("filmstrip"), None);
}

#[test]
#[ignore = "requires a wgpu adapter"]
fn the_selection_is_shared_with_the_tree() {
    let trip = scratch_tree("filmstrip-selection");
    let mut harness = Harness::new();
    harness.open_folder(&trip);
    harness.click_secondary("thumbnail:a.arw");
    assert_eq!(harness.lookup("selected:1"), None, "nothing to count");
    harness.click_with("thumbnail:c.arw", Modifiers::shift());
    assert_eq!(selected(&mut harness), ["a.arw", "b.arw", "c.arw"]);
    harness.find("selected:3");
    harness.click_secondary("file:b.arw");
    harness.find("selected:2");
    assert_eq!(open_photo(&mut harness), None, "nothing was opened");
    harness.keys("secondary-a");
    harness.find("selected:3");
    harness.capture("filmstrip-selection");

    // Text inputs keep the key.
    harness.click_secondary("thumbnail:b.arw");
    harness.keys("secondary-shift-p a secondary-a escape");
    harness.find("selected:2");
    harness.right_click("thumbnail:a.arw");
    harness.draw();
    harness.find("menu:Copy Path");
}

#[test]
#[ignore = "requires a wgpu adapter"]
fn the_order_is_chosen_in_the_header_and_the_palette() {
    let trip = scratch_tree("filmstrip-sort");
    let mut harness = Harness::new();
    harness.open_folder(&trip);
    let library = harness.library.clone();
    let sort = |harness: &mut Harness| harness.cx.update(|cx| library.read(cx).sort());
    harness.click("dropdown:sort");
    harness.draw();
    harness.click("menu:Capture date");
    assert_eq!(sort(&mut harness), LibrarySort::CaptureDate);
    harness.keys("secondary-shift-p");
    for key in "sortbyfile".chars() {
        harness.keys(&key.to_string());
    }
    harness.keys("enter");
    assert_eq!(sort(&mut harness), LibrarySort::Filename);
}

#[test]
#[ignore = "requires a wgpu adapter"]
fn missing_photos_are_shown_but_not_opened() {
    let trip = scratch_tree("filmstrip-missing");
    let mut harness = Harness::new();
    let photos = vec![
        rohditor_catalog::PhotoId::original(trip.join("gone.arw")),
        rohditor_catalog::PhotoId::original(trip.join("a.arw")),
    ];
    let library = harness.library.clone();
    harness.cx.update(|cx| {
        library.update(cx, |library, cx| {
            library
                .create_album("Best", &photos, cx)
                .expect("a new album");
            library.show_album("Best", cx);
        })
    });
    harness.wait_for_library("the album", |library| library.len() == 2);
    harness.click("thumbnail:gone.arw");
    assert_eq!(open_photo(&mut harness), None);
    harness.capture("filmstrip-missing");
    // Stepping skips it.
    harness.keys("right");
    assert_eq!(open_photo(&mut harness), Some(trip.join("a.arw")));
}

#[test]
#[ignore = "requires a wgpu adapter"]
fn an_empty_folder_says_so() {
    let folder = scratch_many("empty", 0);
    let mut harness = Harness::new();
    harness.capture("filmstrip-nothing");
    let library = harness.library.clone();
    let path = folder.clone();
    harness
        .cx
        .update(|cx| library.update(cx, |library, cx| library.open_folder(path, cx)));
    harness.wait_for_library("the folder", |library| {
        library.folder() == Some(&folder) && !library.scanning()
    });
    harness.capture("filmstrip-empty");
    assert_eq!(thumbnails(&mut harness), 0);
}

#[test]
#[ignore = "requires a wgpu adapter"]
fn thousands_of_photos_scroll_and_the_open_one_is_followed() {
    let folder = scratch_many("many", 3000);
    let mut harness = Harness::new();
    harness.open_folder(&folder);
    harness.wait_for_library("the folder", |library| library.len() == 3000);
    // Closed, so that opening it below has a photo to scroll to.
    harness.keys("secondary-j");
    let photo = folder.join("1500.arw");
    harness.with_session(|session, cx| session.open_file(photo, cx));
    harness.cx.run_until_parked();

    // Opening the strip scrolls to the open photo.
    harness.keys("secondary-j");
    harness.draw();
    assert!(in_view(&mut harness, "thumbnail:1500.arw"));
    assert!(thumbnails(&mut harness) < 20, "only those on screen");

    // The wheel scrolls, and stays where it is while thumbnails arrive.
    let strip = harness.find("filmstrip").center();
    harness.scroll(strip, point(px(0.0), px(-126_000.0)));
    assert!(in_view(&mut harness, "thumbnail:2500.arw"));
    harness.scroll(strip, point(px(0.0), px(-9_000_000.0)));
    assert!(in_view(&mut harness, "thumbnail:2999.arw"));
    let library = harness.library.clone();
    harness.cx.update(|cx| library.update(cx, Library::tick));
    assert!(in_view(&mut harness, "thumbnail:2999.arw"));

    // Stepping scrolls back, with the next photo in view too.
    harness.keys("right");
    assert!(in_view(&mut harness, "thumbnail:1501.arw"));
    assert!(in_view(&mut harness, "thumbnail:1502.arw"));
    for _ in 0..15 {
        harness.keys("right");
    }
    assert!(in_view(&mut harness, "thumbnail:1517.arw"));

    // Another folder starts at its first photo.
    let start = Instant::now();
    for _ in 0..20 {
        harness.scroll(strip, point(px(0.0), px(-500.0)));
        harness.draw();
    }
    eprintln!("a scroll step takes {:?}", start.elapsed() / 20);
    let other = scratch_many("other", 100);
    harness.with_session(|session, cx| session.close_document(cx));
    harness.open_folder(&other);
    harness.draw();
    assert!(in_view(&mut harness, "thumbnail:0.arw"));
    harness.capture("filmstrip-many");
}

#[test]
#[ignore = "requires a wgpu adapter"]
fn the_horizontal_scrollbar_drags_and_stays_in_sync_with_other_scrolling() {
    let folder = scratch_many("filmstrip-scrollbar", 100);
    let mut harness = Harness::new();
    harness.open_folder(&folder);
    harness.wait_for_library("the folder", |library| library.len() == 100);
    harness.draw();
    assert!(in_view(&mut harness, "thumbnail:0.arw"));

    let track = harness.find("filmstrip-scrollbar");
    let initial = harness.find("filmstrip-scrollbar-thumb");
    assert!(initial.size.width < track.size.width);
    assert!((initial.left() - track.left()).abs() < px(1.0));
    let selection = selected(&mut harness);
    let at = |fraction: f32| point(track.left() + track.size.width * fraction, track.center().y);

    // Dragging preserves the grab offset and does not select or open a photo.
    let middle = at(0.5);
    harness.press(initial.center(), 1);
    harness.drag_to(middle);
    harness.capture("filmstrip-scrollbar-drag");
    harness.release(middle);
    harness.draw();
    assert!(in_view(&mut harness, "thumbnail:50.arw"));
    assert_eq!(open_photo(&mut harness), None);
    assert_eq!(selected(&mut harness), selection);
    let dragged = harness.find("filmstrip-scrollbar-thumb");
    assert!((dragged.center().x - middle.x).abs() < px(1.0));

    // Dragging beyond the track clamps at the last photo.
    let beyond = point(track.right() + px(200.0), track.center().y);
    harness.press(dragged.center(), 1);
    harness.drag_to(beyond);
    harness.release(beyond);
    harness.draw();
    assert!(in_view(&mut harness, "thumbnail:99.arw"));
    let end = harness.find("filmstrip-scrollbar-thumb");
    assert!((end.right() - track.right()).abs() < px(1.0));

    // A track click centres the thumb at the pointer.
    let quarter = at(0.25);
    harness.press(quarter, 1);
    harness.release(quarter);
    harness.draw();
    assert!(in_view(&mut harness, "thumbnail:25.arw"));

    // Wheel scrolling moves the same thumb back to the start.
    let before = harness.find("filmstrip-scrollbar-thumb").left();
    let strip = harness.find("filmstrip").center();
    harness.scroll(strip, point(px(0.0), px(9_000_000.0)));
    harness.draw();
    assert!(in_view(&mut harness, "thumbnail:0.arw"));
    let start = harness.find("filmstrip-scrollbar-thumb");
    assert!(start.left() < before);
    assert!((start.left() - track.left()).abs() < px(1.0));

    // Opening a photo elsewhere in the library reveals it and moves the thumb too.
    harness.with_session(|session, cx| session.open_file(folder.join("90.arw"), cx));
    harness.cx.run_until_parked();
    harness.draw();
    assert!(in_view(&mut harness, "thumbnail:90.arw"));
    assert!(harness.find("filmstrip-scrollbar-thumb").left() > start.left());
    harness.capture("filmstrip-scrollbar");

    // Dock resizing lays out the track and thumb at the new width.
    harness.keys("secondary-b");
    harness.draw();
    let wider = harness.find("filmstrip-scrollbar");
    assert!(wider.size.width > track.size.width);
    let thumb = harness.find("filmstrip-scrollbar-thumb");
    assert!(thumb.left() >= wider.left() && thumb.right() <= wider.right());
    harness.keys("secondary-b");
    harness.draw();
    assert!((harness.find("filmstrip-scrollbar").size.width - track.size.width).abs() < px(1.0));

    // A source with no overflow hides the scrollbar again.
    let photos = vec![rohditor_catalog::PhotoId::original(folder.join("0.arw"))];
    let library = harness.library.clone();
    harness.cx.update(|cx| {
        library.update(cx, |library, cx| {
            library
                .create_album("One", &photos, cx)
                .expect("a new album");
            library.show_album("One", cx);
        })
    });
    harness.wait_for_library("the one-photo album", |library| library.len() == 1);
    harness.draw();
    assert_eq!(harness.lookup("filmstrip-scrollbar"), None);
}

#[test]
#[ignore = "requires a wgpu adapter"]
fn the_selection_is_rated_and_labelled_by_key_and_filtered_in_the_header() {
    use rohditor_catalog::marks::{ColorLabel, PhotoMarks};

    let trip = scratch_tree("filmstrip-marks");
    let mut harness = Harness::new();
    harness.open_folder(&trip);
    let library = harness.library.clone();
    let marks = |harness: &mut Harness, name: &str| {
        let photo = trip.join(name);
        harness.cx.update(|cx| {
            let catalog = library.read(cx).catalog();
            let index = catalog.entry_index_for_path(&photo).expect("shown");
            catalog.marks(index).expect("shown")
        })
    };
    let shown = |harness: &mut Harness| harness.cx.update(|cx| library.read(cx).len());

    harness.click_secondary("thumbnail:a.arw");
    harness.click_with("thumbnail:b.arw", Modifiers::shift());
    harness.keys("4 6");
    let four_red = PhotoMarks {
        rating: 4,
        label: Some(ColorLabel::Red),
        ..PhotoMarks::default()
    };
    assert_eq!(marks(&mut harness, "a.arw"), four_red);
    assert_eq!(marks(&mut harness, "b.arw"), four_red);
    assert_eq!(marks(&mut harness, "c.arw"), PhotoMarks::default());
    harness.find("marks:a.arw");
    assert_eq!(harness.lookup("marks:c.arw"), None);
    harness.capture("filmstrip-marks");

    // The same label again takes it away; the stars stay.
    harness.click_secondary("thumbnail:b.arw");
    harness.keys("6 2");
    assert_eq!(
        marks(&mut harness, "a.arw"),
        PhotoMarks {
            rating: 2,
            label: None,
            ..PhotoMarks::default()
        }
    );
    assert_eq!(marks(&mut harness, "b.arw"), four_red);

    harness.click("dropdown:rating-filter");
    harness.draw();
    harness.click("menu:3+");
    assert_eq!(shown(&mut harness), 1);
    harness.find("thumbnail:b.arw");
    harness.capture("filmstrip-marks-filtered");

    // Marked down, it leaves the filmstrip, which then says why it is empty.
    harness.click_secondary("thumbnail:b.arw");
    harness.keys("0");
    assert_eq!(shown(&mut harness), 0);
    harness.keys("secondary-shift-p");
    for key in "showanyrating".chars() {
        harness.keys(&key.to_string());
    }
    harness.keys("enter");
    assert_eq!(shown(&mut harness), 3);
}

#[test]
#[ignore = "requires a wgpu adapter"]
fn culling_flags_by_key_advances_and_fades_the_rejected() {
    use rohditor_catalog::marks::{PhotoMarks, PickFlag};

    let trip = scratch_tree("filmstrip-culling");
    let mut harness = Harness::new();
    harness.open_folder(&trip);
    let library = harness.library.clone();
    let marks = |harness: &mut Harness, name: &str| {
        let photo = trip.join(name);
        harness.cx.update(|cx| {
            let catalog = library.read(cx).catalog();
            let index = catalog.entry_index_for_path(&photo).expect("shown");
            catalog.marks(index).expect("shown")
        })
    };
    let flag = |harness: &mut Harness, name: &str| marks(harness, name).flag;
    let shown = |harness: &mut Harness| harness.cx.update(|cx| library.read(cx).len());
    let open = |harness: &mut Harness| open_photo(harness).expect("a photo is open");

    // Each key marks the open photo and opens the next one.
    harness.click("thumbnail:a.arw");
    harness.keys("p");
    assert_eq!(flag(&mut harness, "a.arw"), PickFlag::Picked);
    assert_eq!(open(&mut harness), trip.join("b.arw"));
    harness.keys("x");
    assert_eq!(flag(&mut harness, "b.arw"), PickFlag::Rejected);
    assert_eq!(open(&mut harness), trip.join("c.arw"));
    // A rating advances too, but the last photo has nothing after it.
    harness.keys("3");
    assert_eq!(open(&mut harness), trip.join("c.arw"));
    assert_eq!(
        marks(&mut harness, "c.arw"),
        PhotoMarks {
            rating: 3,
            ..PhotoMarks::default()
        }
    );
    harness.find("rejected:b.arw");
    assert_eq!(harness.lookup("rejected:a.arw"), None);
    // Until the thumbnail worker gave up on the files, which are not photos, the cells show a
    // spinner rather than the faded placeholder.
    harness.wait_for_library("the thumbnails", |library| {
        (0..library.len()).all(|position| library.photo(position).is_some_and(|p| !p.pending))
    });
    harness.draw();
    let shot = harness.capture("filmstrip-culling");
    let picked = ink(&mut harness, &shot, "thumbnail:a.arw");
    let rejected = ink(&mut harness, &shot, "thumbnail:b.arw");
    assert!(rejected < picked * 0.6, "faded: {rejected} vs {picked}");

    // A multi-selection is flagged in place.
    harness.click_secondary("thumbnail:a.arw");
    harness.keys("x");
    assert_eq!(flag(&mut harness, "a.arw"), PickFlag::Rejected);
    assert_eq!(flag(&mut harness, "c.arw"), PickFlag::Rejected);
    assert_eq!(open(&mut harness), trip.join("c.arw"));

    // The filter shows only the rejected, which the next key steps through.
    harness.click("dropdown:flag-filter");
    harness.draw();
    harness.click("menu:Rejected");
    assert_eq!(shown(&mut harness), 3);
    harness.click("thumbnail:a.arw");
    harness.keys("u");
    assert_eq!(flag(&mut harness, "a.arw"), PickFlag::Unflagged);
    assert_eq!(open(&mut harness), trip.join("b.arw"), "a left the filter");
    assert_eq!(shown(&mut harness), 2);
    harness.capture("filmstrip-culling-rejected");

    // Without auto-advance the open photo stays.
    harness.with_session(|session, cx| {
        session.change_settings(|settings| settings.set_auto_advance(false), cx);
    });
    harness.keys("secondary-shift-p");
    for key in "showanyflag".chars() {
        harness.keys(&key.to_string());
    }
    harness.keys("enter");
    assert_eq!(shown(&mut harness), 3);
    harness.keys("p");
    assert_eq!(flag(&mut harness, "b.arw"), PickFlag::Picked);
    assert_eq!(open(&mut harness), trip.join("b.arw"));
}

/// How far the upper part of a thumbnail (its picture, above the marks) differs from the color
/// at its top-left corner, on average per pixel.
fn ink(harness: &mut Harness, shot: &image::RgbaImage, name: &str) -> f64 {
    let cell = harness.find(name);
    let scale = f64::from(shot.width()) / f64::from(WINDOW.width.as_f32());
    let at = |x: f32, y: f32| ((f64::from(x) * scale) as u32, (f64::from(y) * scale) as u32);
    let (left, top) = at(cell.left().as_f32() + 6.0, cell.top().as_f32() + 6.0);
    let (right, bottom) = at(
        cell.right().as_f32() - 6.0,
        cell.top().as_f32() + cell.size.height.as_f32() * 0.65,
    );
    let ground = *shot.get_pixel(left, top);
    let mut total = 0.0;
    for y in top..bottom {
        for x in left..right {
            let pixel = shot.get_pixel(x, y);
            total += (0..3)
                .map(|channel| (f64::from(pixel[channel]) - f64::from(ground[channel])).abs())
                .sum::<f64>();
        }
    }
    total / f64::from((right - left) * (bottom - top))
}

/// A folder with the given (empty) files.
fn scratch_files(name: &str, files: &[&str]) -> PathBuf {
    let folder = std::env::temp_dir().join(format!("rohditor-desktop-filmstrip-{name}"));
    drop(std::fs::remove_dir_all(&folder));
    std::fs::create_dir_all(&folder).expect("scratch folder");
    for file in files {
        std::fs::write(folder.join(file), b"not a photo").expect("file");
    }
    folder
}

/// Show `folder` and wait until it was scanned, whether it has supported photos or not.
fn show_folder(harness: &mut Harness, folder: &Path) {
    let library = harness.library.clone();
    let root = folder.to_path_buf();
    harness
        .cx
        .update(|cx| library.update(cx, |library, cx| library.open_folder(root, cx)));
    harness.wait_for_library("the folder scanned", |library| {
        // The unsupported formats arrive before the scan ends.
        library.folder() == Some(folder) && !library.scanning()
    });
    harness.draw();
}

#[test]
#[ignore = "requires a wgpu adapter"]
fn the_filmstrip_says_which_raw_files_are_not_supported_yet() {
    let folder = scratch_files(
        "unsupported",
        &["a.arw", "b.RAF", "c.raf", "d.orf", "e.jpg"],
    );
    let mut harness = Harness::new();
    show_folder(&mut harness, &folder);
    harness.find("thumbnail:a.arw");
    harness.find("unsupported-raw");
    let library = harness.library.clone();
    let note = harness
        .cx
        .update(|cx| library.read(cx).unsupported_raw_note());
    assert_eq!(note.as_deref(), Some("1 ORF, 2 RAF not supported yet"));
    harness.capture("filmstrip-unsupported-raw");
}

#[test]
#[ignore = "requires a wgpu adapter"]
fn a_folder_of_unsupported_raw_files_is_not_just_empty() {
    let folder = scratch_files("only-unsupported", &["a.RAF", "b.RAF"]);
    let mut harness = Harness::new();
    show_folder(&mut harness, &folder);
    assert_eq!(thumbnails(&mut harness), 0);
    harness.find("unsupported-raw");
    harness.capture("filmstrip-only-unsupported-raw");
}
