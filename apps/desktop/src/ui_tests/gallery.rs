//! The gallery, most of it with files that are not photos.

use super::files::{open_photo, scratch_tree, selected};
use super::filmstrip::scratch_many;
use super::*;

/// Whether the whole thumbnail is inside the grid.
fn in_view(harness: &mut Harness, name: &str) -> bool {
    let grid = harness.find("gallery");
    harness.lookup(name).is_some_and(|thumbnail| {
        thumbnail.top() >= grid.top() && thumbnail.bottom() <= grid.bottom()
    })
}

fn thumbnails(harness: &mut Harness) -> usize {
    let visible = harness.visible();
    let is_thumbnail = |(name, _): &&(String, Bounds<Pixels>)| name.starts_with("thumbnail:");
    visible.iter().filter(is_thumbnail).count()
}

fn double_click(harness: &mut Harness, name: &str) {
    let position = harness.find(name).center();
    for click_count in [1, 2] {
        harness.press(position, click_count);
        harness.send(PlatformInput::MouseUp(MouseUpEvent {
            button: MouseButton::Left,
            position,
            click_count,
            ..Default::default()
        }));
    }
}

#[test]
#[ignore = "requires a wgpu adapter"]
fn the_gallery_and_the_editor_take_turns_with_one_selection() {
    let trip = scratch_tree("gallery-switch");
    let mut harness = Harness::new();
    harness.open_folder(&trip);
    harness.keys("g");
    harness.find("gallery");
    assert_eq!(harness.lookup("filmstrip"), None);
    assert_eq!(harness.lookup("viewport"), None);
    for name in ["a", "b", "c"] {
        harness.find(&format!("thumbnail:{name}.arw"));
    }

    // A click selects without opening; the arrow keys move the selection.
    harness.click("thumbnail:b.arw");
    assert_eq!(selected(&mut harness), ["b.arw"]);
    harness.keys("right");
    assert_eq!(selected(&mut harness), ["c.arw"]);
    harness.keys("left left");
    assert_eq!(selected(&mut harness), ["a.arw"]);
    assert_eq!(open_photo(&mut harness), None, "nothing was opened");
    harness.capture("gallery");

    // Enter opens the photo at the cursor in the editor.
    harness.keys("enter");
    assert_eq!(harness.lookup("gallery"), None);
    harness.find("filmstrip");
    assert_eq!(open_photo(&mut harness), Some(trip.join("a.arw")));

    // G returns to the gallery at the same photo, and E leaves it again.
    harness.keys("g");
    harness.find("gallery");
    assert_eq!(selected(&mut harness), ["a.arw"]);
    harness.keys("right e");
    assert_eq!(harness.lookup("gallery"), None);
    assert_eq!(open_photo(&mut harness), Some(trip.join("b.arw")));

    // The buttons in the title bar, and a double click.
    harness.click("button:show-gallery");
    harness.find("gallery");
    double_click(&mut harness, "thumbnail:c.arw");
    assert_eq!(harness.lookup("gallery"), None);
    assert_eq!(open_photo(&mut harness), Some(trip.join("c.arw")));
    harness.click("button:show-gallery");
    harness.click("button:show-editor");
    assert_eq!(harness.lookup("gallery"), None);
    assert_eq!(open_photo(&mut harness), Some(trip.join("c.arw")));
}

#[test]
#[ignore = "requires a wgpu adapter"]
fn the_gallery_marks_filters_and_selects_like_the_filmstrip() {
    let trip = scratch_tree("gallery-marks");
    let mut harness = Harness::new();
    harness.open_folder(&trip);
    harness.keys("g");
    harness.click("thumbnail:a.arw");
    harness.click_with("thumbnail:c.arw", Modifiers::shift());
    assert_eq!(selected(&mut harness), ["a.arw", "b.arw", "c.arw"]);
    harness.find("selected:3");
    harness.click_secondary("thumbnail:b.arw");
    assert_eq!(selected(&mut harness), ["a.arw", "c.arw"]);
    harness.keys("4 6");
    harness.find("marks:a.arw");
    harness.find("marks:c.arw");
    assert_eq!(harness.lookup("marks:b.arw"), None);

    harness.click("dropdown:rating-filter");
    harness.draw();
    harness.click("menu:3+");
    let library = harness.library.clone();
    assert_eq!(harness.cx.update(|cx| library.read(cx).len()), 2);
    assert_eq!(harness.lookup("thumbnail:b.arw"), None);
    harness.capture("gallery-marks-filtered");

    // The selection is the filmstrip's too.
    harness.keys("secondary-a e");
    harness.find("filmstrip");
    harness.find("selected:2");
}

#[test]
#[ignore = "requires a wgpu adapter"]
fn culling_in_the_gallery_flags_by_key_advances_the_cursor_and_fades_the_rejected() {
    use rohditor_sidecar::marks::PickFlag;

    let trip = scratch_tree("gallery-culling");
    let mut harness = Harness::new();
    harness.open_folder(&trip);
    harness.keys("g");
    let library = harness.library.clone();
    let flag = |harness: &mut Harness, name: &str| {
        let photo = trip.join(name);
        harness.cx.update(|cx| {
            let catalog = library.read(cx).catalog();
            let index = catalog.entry_index_for_path(&photo).expect("shown");
            catalog.marks(index).expect("shown").flag
        })
    };

    // Each key marks the photo at the cursor and moves the cursor to the next one, without
    // opening anything.
    harness.click("thumbnail:a.arw");
    harness.keys("p");
    assert_eq!(flag(&mut harness, "a.arw"), PickFlag::Picked);
    assert_eq!(selected(&mut harness), ["b.arw"]);
    harness.keys("x");
    assert_eq!(flag(&mut harness, "b.arw"), PickFlag::Rejected);
    assert_eq!(selected(&mut harness), ["c.arw"]);
    // The last photo has nothing after it.
    harness.keys("x");
    assert_eq!(flag(&mut harness, "c.arw"), PickFlag::Rejected);
    assert_eq!(selected(&mut harness), ["c.arw"]);
    assert_eq!(open_photo(&mut harness), None, "nothing was opened");
    harness.find("rejected:b.arw");
    harness.find("rejected:c.arw");
    assert_eq!(harness.lookup("rejected:a.arw"), None);
    harness.capture("gallery-culling");

    // A multi-selection is flagged in place.
    harness.click("thumbnail:a.arw");
    harness.click_with("thumbnail:b.arw", Modifiers::shift());
    harness.keys("u");
    assert_eq!(flag(&mut harness, "a.arw"), PickFlag::Unflagged);
    assert_eq!(flag(&mut harness, "b.arw"), PickFlag::Unflagged);
    assert_eq!(selected(&mut harness), ["a.arw", "b.arw"]);

    // Without auto-advance the cursor stays.
    harness.with_session(|session, cx| {
        session.change_settings(|settings| settings.set_auto_advance(false), cx);
    });
    harness.click("thumbnail:a.arw");
    harness.keys("p");
    assert_eq!(flag(&mut harness, "a.arw"), PickFlag::Picked);
    assert_eq!(selected(&mut harness), ["a.arw"]);
}

#[test]
#[ignore = "requires a wgpu adapter"]
fn thousands_of_photos_scroll_and_the_cursor_is_followed() {
    let folder = scratch_many("gallery-many", 3000);
    let mut harness = Harness::new();
    harness.open_folder(&folder);
    harness.wait_for_library("the folder", |library| library.len() == 3000);
    let photo = folder.join("1500.arw");
    harness.with_session(|session, cx| session.open_file(photo, cx));
    harness.cx.run_until_parked();

    // The gallery opens at the open photo, and builds only the rows on screen.
    harness.keys("g");
    harness.draw();
    assert!(in_view(&mut harness, "thumbnail:1500.arw"));
    let shown = thumbnails(&mut harness);
    assert!(shown < 100, "only those on screen, not {shown}");

    // Down moves a row and keeps the cursor in view.
    let row = |harness: &mut Harness, name: &str| harness.find(name).top();
    let first = row(&mut harness, "thumbnail:1500.arw");
    for _ in 0..10 {
        harness.keys("down");
    }
    let cursor = selected(&mut harness);
    assert_eq!(cursor.len(), 1);
    assert!(in_view(&mut harness, &format!("thumbnail:{}", cursor[0])));
    let below: usize = cursor[0]
        .trim_end_matches(".arw")
        .parse()
        .expect("a number");
    assert!(below > 1510, "ten rows further, not at {below}");
    harness.keys("left");
    assert!(row(&mut harness, &format!("thumbnail:{}.arw", below - 1)) > first);

    // The wheel scrolls; End and Home go to the ends.
    let grid = harness.find("gallery").center();
    let start = Instant::now();
    for _ in 0..20 {
        harness.scroll(grid, point(px(0.0), px(-500.0)));
        harness.draw();
    }
    eprintln!("a scroll step takes {:?}", start.elapsed() / 20);
    harness.keys("end");
    assert!(in_view(&mut harness, "thumbnail:2999.arw"));
    harness.keys("home");
    assert!(in_view(&mut harness, "thumbnail:0.arw"));
    harness.capture("gallery-many");
}

#[test]
#[ignore = "requires a wgpu adapter"]
fn the_thumbnail_size_is_chosen_with_the_slider_and_the_grid_reflows() {
    let folder = scratch_many("gallery-size", 40);
    let mut harness = Harness::new();
    harness.open_folder(&folder);
    harness.keys("g");
    let cell = |harness: &mut Harness| harness.find("thumbnail:0.arw").size;
    let before = cell(&mut harness);

    let slider = harness.find("thumbnail-size");
    let at = |fraction: f32| {
        point(
            slider.left() + slider.size.width * fraction,
            slider.center().y,
        )
    };
    harness.press(at(0.5), 1);
    harness.drag_to(at(1.0));
    harness.release(at(1.0));
    let large = cell(&mut harness);
    assert!(large.height > before.height, "{large:?} after {before:?}");
    let few = columns(&mut harness);
    harness.capture("gallery-large");

    harness.press(at(0.0), 1);
    harness.release(at(0.0));
    let small = cell(&mut harness);
    assert!(small.height < before.height, "{small:?} after {before:?}");
    let many = columns(&mut harness);
    assert!(many > few, "{many} columns after {few}");
    harness.capture("gallery-small");

    // Wider without the files, the grid reflows into more columns.
    harness.keys("secondary-b");
    harness.draw();
    let more = columns(&mut harness);
    assert!(more > many, "{more} columns after {many}");
}

/// How many thumbnails the first row has.
fn columns(harness: &mut Harness) -> usize {
    let top = harness.find("thumbnail:0.arw").top();
    let visible = harness.visible();
    let in_first_row = |(name, bounds): &&(String, Bounds<Pixels>)| {
        name.starts_with("thumbnail:") && bounds.top() == top
    };
    visible.iter().filter(in_first_row).count()
}

/// The gallery of real photos, for its screenshot.
#[test]
#[ignore = "requires a wgpu adapter"]
fn the_gallery_shows_the_thumbnails_of_photos() {
    let Some((mut harness, _first, second)) = opened("gallery-photos") else {
        return;
    };
    harness.keys("g");
    harness.wait_for_library("the thumbnails", |library| {
        (0..library.len()).all(|position| {
            library
                .photo(position)
                .is_some_and(|photo| photo.thumbnail.is_some())
        })
    });
    harness.draw();
    harness.capture("gallery-photos");
    harness.keys("right enter");
    assert_eq!(open_photo(&mut harness), Some(second));
}

/// The mean brightness of the middle of a thumbnail.
fn thumbnail_brightness(harness: &mut Harness, name: &str) -> f64 {
    let bounds = harness.find(name);
    let shot = harness.screenshot();
    let scale = shot.width() as f32 / WINDOW.width.as_f32();
    let center = bounds.center();
    let start = |middle: Pixels| (middle.as_f32() * scale) as u32 - 10;
    let middle = image::imageops::crop_imm(&shot, start(center.x), start(center.y), 20, 20);
    let sum: u32 = (middle.to_image().pixels())
        .map(|pixel| {
            pixel.0[..3]
                .iter()
                .map(|&value| u32::from(value))
                .sum::<u32>()
        })
        .sum();
    f64::from(sum) / (20.0 * 20.0 * 3.0)
}

#[test]
#[ignore = "requires a wgpu adapter and ROHDITOR_RAW"]
fn thumbnails_follow_the_edits() {
    let Some((mut harness, first, _)) = opened("gallery-edits") else {
        return;
    };
    let ready = |library: &Library| {
        (0..library.len()).all(|position| {
            library
                .photo(position)
                .is_some_and(|photo| photo.thumbnail.is_some())
        })
    };
    harness.keys("g");
    harness.wait_for_library("the camera's thumbnails", ready);
    let before = thumbnail_brightness(&mut harness, "thumbnail:A.ARW");
    let untouched = thumbnail_brightness(&mut harness, "thumbnail:B.ARW");

    harness.keys("e");
    let slider = harness.find(EXPOSURE).center();
    harness.press(slider, 1);
    harness.drag_to(slider - point(px(60.0), px(0.0)));
    harness.release(slider - point(px(60.0), px(0.0)));
    harness.wait_until("the autosave", |session| {
        session
            .document()
            .is_some_and(|document| !document.is_dirty())
    });
    assert!(
        rohditor_sidecar::load_recipe(&rohditor_sidecar::PhotoId::original(&first))
            .expect("sidecar is readable")
            .is_some()
    );
    harness.keys("g");
    let deadline = Instant::now() + Duration::from_secs(60);
    while thumbnail_brightness(&mut harness, "thumbnail:A.ARW") > before * 0.7 {
        assert!(Instant::now() < deadline, "the thumbnail shows no edit");
        harness.wait_for_library("thumbnails", ready);
        std::thread::sleep(Duration::from_millis(50));
    }
    let other = thumbnail_brightness(&mut harness, "thumbnail:B.ARW");
    assert!((other - untouched).abs() < 1.0, "B was not edited");
    harness.capture("gallery-edited");
}
