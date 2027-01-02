//! The before/after comparison: the toggle, the split and the before that follows the edit.

use gpui::KeyDownEvent;
use rohditor_demosaic::DemosaicAlgorithm;
use rohditor_edit::DemosaicMethod;
use rohditor_engine::open_document::{BeforeBaseline, ComparedDemosaic, OpenDocument};
use rohditor_engine::view::ComparisonMode;

use super::settings::{NIND_CONFIG, tiny_model};
use super::*;

/// The before is shown and nothing is rendering any more.
fn compared(session: &Session) -> bool {
    settled(session)
        && session.before_display().is_some()
        && session
            .document()
            .and_then(|document| document.comparison())
            .is_some_and(|comparison| comparison.is_current())
}

/// Whether the GPU rendered the before that is shown.
fn gpu_before(session: &Session) -> bool {
    session.before_display().is_some_and(Display::is_gpu)
}

fn before_revision(harness: &mut Harness) -> Option<u64> {
    harness.with_session(|session, _| {
        let comparison = session.document()?.comparison()?;
        comparison.request().map(|request| request.revision)
    })
}

fn mode(harness: &mut Harness) -> Option<ComparisonMode> {
    harness.with_session(|session, _| session.comparison().mode())
}

fn no_before_left(harness: &mut Harness) -> bool {
    harness.with_session(|session, _| {
        session.before_display().is_none()
            && session
                .document()
                .is_some_and(|document| document.comparison().is_none())
    })
}

/// The points a quarter of the viewport's width left and right of its center.
pub(super) fn quarters(harness: &mut Harness) -> (Point<Pixels>, Point<Pixels>) {
    let viewport = harness.find("viewport");
    let offset = point(viewport.size.width / 4.0, px(0.0));
    (viewport.center() - offset, viewport.center() + offset)
}

/// Whether the two shots are the same within `area`.
fn same_in(area: Bounds<Pixels>, one: &image::RgbaImage, other: &image::RgbaImage) -> bool {
    let scale = one.width() as f32 / WINDOW.width.as_f32();
    let device = |value: Pixels| (value.as_f32() * scale) as u32;
    (device(area.top())..device(area.bottom())).all(|y| {
        (device(area.left())..device(area.right()))
            .all(|x| one.get_pixel(x, y) == other.get_pixel(x, y))
    })
}

/// The points a quarter of the viewport's height above and below its center.
fn top_and_bottom(harness: &mut Harness) -> (Point<Pixels>, Point<Pixels>) {
    let viewport = harness.find("viewport");
    let offset = point(px(0.0), viewport.size.height / 4.0);
    (viewport.center() - offset, viewport.center() + offset)
}

/// Without a GPU: the edit is developed and shown, and the before (if any) is up to date.
fn shown_on_the_cpu(session: &Session) -> bool {
    session.document().is_some_and(|document| {
        document.preview.status.is_none()
            && document.edits.recipe().rendering.camera_tone.is_some()
            && document.preview.histogram_revision == Some(document.edits.revision())
            && document
                .comparison()
                .is_none_or(|comparison| comparison.is_current())
    })
}

/// Brighten the edit, so that it differs from the before.
fn brighten(harness: &mut Harness) {
    set_exposure(harness);
    harness.wait_until("the edited preview", settled);
}

/// Type an exposure of +2 EV.
fn set_exposure(harness: &mut Harness) {
    let row = harness.find(EXPOSURE);
    let value = point(row.right() - px(20.0), row.center().y);
    harness.press(value, 1);
    harness.release(value);
    harness.keys("2 enter");
    assert_eq!(harness.exposure(), 2.0);
}

#[test]
#[ignore = "requires a wgpu adapter and ROHDITOR_RAW"]
fn the_split_compares_the_edit_with_its_default_development() {
    let Some((mut harness, _, second)) = opened("comparison") else {
        return;
    };
    brighten(&mut harness);

    harness.keys("y");
    assert_eq!(mode(&mut harness), Some(ComparisonMode::Split));
    harness.wait_until("the before", compared);
    harness.find("comparison-label:Before");
    harness.find("comparison-label:After");
    let (before, edit) = harness.with_session(|session, _| {
        let size = |display: &Display| (display.width, display.height);
        (
            session.before_display().map(size),
            session.display().map(size),
        )
    });
    println!("before {before:?}, edit {edit:?}");
    // Both sides come from one GPU source.
    assert!(harness.with_session(|session, _| gpu_before(session)));
    let (left, right) = quarters(&mut harness);
    let shot = harness.capture("comparison-split");
    assert!(
        brightness(&shot, left) + 20.0 < brightness(&shot, right),
        "the before left of the divider is darker than the brightened edit"
    );

    // An edit of the development leaves the before alone.
    let revision = before_revision(&mut harness);
    harness.keys("secondary-z");
    harness.wait_until("the undone edit", compared);
    assert_eq!(before_revision(&mut harness), revision);
    harness.keys("secondary-shift-z");
    harness.wait_until("the redone edit", compared);

    // The divider follows a drag, and nothing is rendered for it.
    let state = |harness: &mut Harness| {
        let revision = before_revision(harness);
        harness.with_session(|session, _| {
            let document = session.document().expect("open");
            (
                document.edits.revision(),
                document.preview.status.clone(),
                revision,
            )
        })
    };
    let rendering = state(&mut harness);
    let divider = harness.find("comparison-divider").center();
    harness.press(divider, 1);
    harness.drag_to(divider + point(px(75.0), px(0.0)));
    harness.drag_to(divider + point(px(150.0), px(0.0)));
    harness.release(divider + point(px(150.0), px(0.0)));
    let split = harness.with_session(|session, _| session.comparison().split());
    assert!(split > 0.55, "the divider moved right: {split}");
    assert_eq!(state(&mut harness), rendering, "no render for a divider");
    let shot = harness.capture("comparison-split-moved");
    assert!(brightness(&shot, harness.find("viewport").center()) + 20.0 < brightness(&shot, right));

    // Both sides zoom together, and panning leaves the divider where it is.
    let viewport = harness.find("viewport");
    harness.scroll(viewport.center(), point(px(0.0), px(200.0)));
    harness.wait_until("the zoomed comparison", compared);
    assert!(harness.with_session(|session, _| {
        session
            .document()
            .is_some_and(|document| !document.preview.view.is_fit())
    }));
    let divider = harness.find("comparison-divider");
    let grab = point(divider.center().x - px(200.0), divider.center().y);
    harness.press(grab, 1);
    harness.drag_to(grab + point(px(40.0), px(10.0)));
    harness.release(grab + point(px(40.0), px(10.0)));
    assert_eq!(harness.find("comparison-divider"), divider);

    // Source 1:1 keeps comparing: the before is the fitted frame, scaled into the edit's place.
    harness.keys("secondary-1");
    harness.wait_until("the source-resolution frame", |session| {
        session.document().is_some_and(|document| {
            document.preview.status.is_none()
                && document.preview.source == Some(PreviewSource::OneToOneGpu)
        })
    });
    assert_eq!(mode(&mut harness), Some(ComparisonMode::Split));
    harness.wait_until("the before at 1:1", compared);
    let (left, right) = quarters(&mut harness);
    let shot = harness.capture("comparison-split-1to1");
    assert!(brightness(&shot, left) + 20.0 < brightness(&shot, right));
    harness.keys("secondary-0");
    harness.wait_until("the fitted frame", compared);

    // The clipping overlay is drawn on the edit's side only.
    let area = harness.find("viewport");
    let divider_x = harness.find("comparison-divider").center().x;
    let plain = harness.capture("comparison-clipping-off");
    harness.keys("j");
    let tinted = harness.capture("comparison-clipping-on");
    let scale = plain.width() as f32 / WINDOW.width.as_f32();
    let (mut left_changed, mut right_changed) = (0, 0);
    for y in (area.top().as_f32() * scale) as u32..(area.bottom().as_f32() * scale) as u32 {
        for x in (area.left().as_f32() * scale) as u32..(area.right().as_f32() * scale) as u32 {
            if plain.get_pixel(x, y) != tinted.get_pixel(x, y) {
                if (x as f32) < divider_x.as_f32() * scale - 2.0 {
                    left_changed += 1;
                } else {
                    right_changed += 1;
                }
            }
        }
    }
    println!("tinted pixels: {left_changed} left, {right_changed} right of the divider");
    assert_eq!(left_changed, 0, "nothing is tinted on the before");
    assert!(right_changed > 1000, "the edit is tinted");
    harness.keys("j");

    // The mode stays for the next photo.
    harness.open(second);
    harness.wait_until("the next photo's before", compared);
    assert_eq!(mode(&mut harness), Some(ComparisonMode::Split));

    // Turning it off ends the comparison and frees the before's frame.
    harness.keys("y");
    assert_eq!(mode(&mut harness), None);
    assert!(no_before_left(&mut harness));
}

/// As on macOS and Windows: the engine renders on a device of its own.
#[test]
#[ignore = "requires a wgpu adapter and ROHDITOR_RAW"]
fn copies_of_gpu_frames_show_the_before_too() {
    device::ignore_gpuis_device();
    let Some((mut harness, ..)) = opened("comparison-copies") else {
        return;
    };
    brighten(&mut harness);
    harness.keys("y");
    harness.wait_until("the before", compared);
    assert!(harness.with_session(|session, _| {
        gpu_before(session) && session.before_display().is_some_and(Display::is_in_atlas)
    }));
    let (left, right) = quarters(&mut harness);
    let shot = harness.capture("comparison-copies");
    assert!(brightness(&shot, left) + 20.0 < brightness(&shot, right));

    // Clipped highlights depend on the white balance, so the CPU takes over, and back.
    let clip = |harness: &mut Harness, method| {
        harness.with_session(|session, cx| session.set_highlight_method(method, cx));
    };
    harness.with_session(|session, cx| {
        session.set_white_balance(rohditor_edit::WhiteBalancePreset::Tungsten, cx);
    });
    harness.wait_until("the edit with another white balance", compared);
    assert!(harness.with_session(|session, _| gpu_before(session)));
    clip(&mut harness, rohditor_edit::HighlightMethod::Clip);
    harness.wait_until("the before from the CPU", |session| {
        compared(session) && !gpu_before(session)
    });
    clip(&mut harness, rohditor_edit::HighlightMethod::Opposed);
    harness.wait_until("the before from the GPU", |session| {
        compared(session) && gpu_before(session)
    });
}

#[test]
#[ignore = "requires a wgpu adapter and ROHDITOR_RAW"]
fn the_toggle_shows_the_before_in_place_of_the_edit() {
    let Some((mut harness, ..)) = opened("comparison-toggle") else {
        return;
    };
    brighten(&mut harness);
    let viewport = harness.find("viewport");
    let edited = harness.capture("comparison-edited");

    harness.keys("\\");
    assert_eq!(mode(&mut harness), Some(ComparisonMode::Before));
    harness.wait_until("the before", compared);
    harness.find("comparison-label:Before");
    let shot = harness.capture("comparison-before");
    assert!(brightness(&shot, viewport.center()) + 20.0 < brightness(&edited, viewport.center()));

    harness.keys("\\");
    assert_eq!(mode(&mut harness), None);
    assert!(no_before_left(&mut harness));
    harness.wait_until("the edit", settled);
    // Only the photo area: the rest of the window may show hover or focus.
    let restored = harness.capture("comparison-restored");
    assert!(same_in(viewport, &edited, &restored), "the edit is back");
}

#[test]
#[ignore = "requires a wgpu adapter and ROHDITOR_RAW"]
fn the_cpu_renders_the_before_through_the_worker() {
    let Some((first, _)) = scratch_photos("comparison-cpu") else {
        return;
    };
    let mut harness = Harness::start(WINDOW, || None);
    harness.with_session(|session, cx| session.open_file(first, cx));
    harness.wait_until("the developed preview", shown_on_the_cpu);
    harness.keys("y");
    harness.wait_until("the before", |session| {
        shown_on_the_cpu(session) && session.before_display().is_some()
    });
    let source = harness.with_session(|session, _| {
        session
            .document()
            .and_then(|document| document.comparison())
            .and_then(|comparison| comparison.preview().source)
    });
    assert!(source.is_some_and(|source| !source.is_gpu()));
    let shot = harness.capture("comparison-cpu");
    let (left, right) = quarters(&mut harness);
    // An unedited photo is its own before: both sides match.
    assert!((brightness(&shot, left) - brightness(&shot, right)).abs() < 40.0);
}

#[test]
#[ignore = "requires a wgpu adapter and ROHDITOR_RAW"]
fn side_by_side_shows_the_before_and_the_edit_in_their_own_halves() {
    let Some((mut harness, ..)) = opened("comparison-side-by-side") else {
        return;
    };
    brighten(&mut harness);

    // No key: the mode is chosen in the toolbar's dropdown or the command palette.
    harness.with_session(|session, cx| session.toggle_comparison(ComparisonMode::SideBySide, cx));
    assert_eq!(mode(&mut harness), Some(ComparisonMode::SideBySide));
    harness.wait_until("the before", compared);
    harness.find("comparison-label:Before");
    harness.find("comparison-label:After");
    harness.find("comparison-separator");
    let (left, right) = quarters(&mut harness);
    let shot = harness.capture("comparison-side-by-side");
    assert!(
        brightness(&shot, left) + 20.0 < brightness(&shot, right),
        "the before in the left half is darker than the brightened edit"
    );

    // Both halves zoom together, wherever the pointer is.
    harness.scroll(left, point(px(0.0), px(200.0)));
    harness.wait_until("the zoomed comparison", compared);
    assert!(harness.with_session(|session, _| {
        session
            .document()
            .is_some_and(|document| !document.preview.view.is_fit())
    }));

    harness.with_session(|session, cx| session.toggle_comparison(ComparisonMode::SideBySide, cx));
    assert_eq!(mode(&mut harness), None);
    assert!(no_before_left(&mut harness));
}

#[test]
#[ignore = "requires a wgpu adapter and ROHDITOR_RAW"]
fn the_before_is_the_default_development_or_the_photo_as_opened() {
    let Some((first, second)) = scratch_photos("comparison-baseline") else {
        return;
    };
    // On the CPU, so that it runs where GPUI doesn't share a wgpu device too.
    let mut harness = Harness::start(WINDOW, || None);
    let shown = |session: &Session| {
        session.document().is_some_and(|document| {
            document.preview.status.is_none()
                && document.edits.recipe().rendering.camera_tone.is_some()
                && document.preview.histogram_revision == Some(document.edits.revision())
                && document
                    .comparison()
                    .is_none_or(|comparison| comparison.is_current())
        })
    };
    let compared = |session: &Session| shown(session) && session.before_display().is_some();
    let baseline =
        |harness: &mut Harness| harness.with_session(|session, _| session.compared_with().clone());
    // A photo that was edited before it was opened.
    harness.with_session(|session, cx| session.open_file(first.clone(), cx));
    harness.wait_until("the developed preview", shown);
    set_exposure(&mut harness);
    harness.wait_until("the brightened preview", shown);
    harness.with_session(|session, cx| session.close_document(cx));
    harness.with_session(|session, cx| session.open_file(first, cx));
    harness.wait_until("the reopened preview", shown);

    assert_eq!(baseline(&mut harness), BeforeBaseline::Default);
    let (left, _) = quarters(&mut harness);
    let edit = harness.capture("comparison-baseline-edit");
    harness.keys("y");
    harness.wait_until("the default before", compared);
    let before = harness.with_session(|session, _| session.before_baseline());
    assert_eq!(before, Some(BeforeBaseline::Default));
    // The split's left half shows the before.
    let shot = harness.capture("comparison-baseline-default");
    assert!(
        brightness(&shot, left) + 20.0 < brightness(&edit, left),
        "the default development is darker than the brightened photo"
    );

    // Chosen in the comparison's dropdown, it renders the before again.
    harness.click("dropdown:compare");
    harness.click("menu:Compare with the photo as opened");
    assert_eq!(baseline(&mut harness), BeforeBaseline::AtOpen);
    harness.wait_until("the before as opened", |session| {
        compared(session) && session.before_baseline() == Some(BeforeBaseline::AtOpen)
    });
    let shot = harness.capture("comparison-baseline-opened");
    assert!(
        (brightness(&shot, left) - brightness(&edit, left)).abs() < 3.0,
        "an unchanged photo is the same as opened"
    );

    // The choice stays for the next comparison and the next photo.
    harness.keys("y");
    assert_eq!(mode(&mut harness), None);
    harness.with_session(|session, cx| session.open_file(second, cx));
    harness.wait_until("the second photo", shown);
    harness.keys("y");
    harness.wait_until("the before of the second photo", compared);
    let before = harness.with_session(|session, _| session.before_baseline());
    assert_eq!(before, Some(BeforeBaseline::AtOpen));
}

/// Holding the key of "compare before" shows the before only while it is held; its key repeats
/// don't toggle it. Without a photo: only the mode is checked.
#[test]
#[ignore = "requires a wgpu adapter"]
fn holding_the_before_key_peeks_and_a_tap_toggles() {
    let mut harness = Harness::start(WINDOW, || None);
    let mut backslash = Keystroke::parse("\\").expect("valid keystroke");
    backslash.key_char = Some("\\".to_owned());
    let key_down = |harness: &mut Harness, is_held| {
        harness.send(PlatformInput::KeyDown(KeyDownEvent {
            keystroke: backslash.clone(),
            is_held,
            prefer_character_input: false,
        }));
    };
    let key_up = |harness: &mut Harness| {
        harness.send(PlatformInput::KeyUp(KeyUpEvent {
            keystroke: backslash.clone(),
        }));
    };

    // Held: shown while held, through the key repeats, and gone on release.
    key_down(&mut harness, false);
    assert_eq!(mode(&mut harness), Some(ComparisonMode::Before));
    for _ in 0..3 {
        key_down(&mut harness, true);
        assert_eq!(mode(&mut harness), Some(ComparisonMode::Before));
    }
    std::thread::sleep(crate::workspace::PEEK_HOLD);
    key_up(&mut harness);
    assert_eq!(mode(&mut harness), None);

    // Tapped: it stays, and the next tap turns it off.
    harness.keys("\\");
    assert_eq!(mode(&mut harness), Some(ComparisonMode::Before));
    harness.keys("\\");
    assert_eq!(mode(&mut harness), None);

    // Held while another mode is shown: it switches to the before and back off on release, like
    // the key does without holding.
    harness.keys("y");
    key_down(&mut harness, false);
    assert_eq!(mode(&mut harness), Some(ComparisonMode::Before));
    std::thread::sleep(crate::workspace::PEEK_HOLD);
    key_up(&mut harness);
    assert_eq!(mode(&mut harness), None);

    // Held while the before is shown: the press turns it off, and the release leaves it off.
    harness.keys("\\");
    key_down(&mut harness, false);
    assert_eq!(mode(&mut harness), None);
    std::thread::sleep(crate::workspace::PEEK_HOLD);
    key_up(&mut harness);
    assert_eq!(mode(&mut harness), None);

    // Released while a text field has the focus (the palette opened mid-hold): the release still
    // reaches the workspace, which captures key ups for everything inside it.
    key_down(&mut harness, false);
    assert_eq!(mode(&mut harness), Some(ComparisonMode::Before));
    harness.keys("ctrl-shift-p");
    let palette_open = |harness: &mut Harness| {
        harness
            .visible()
            .iter()
            .any(|(name, _)| name.starts_with("entry:"))
    };
    assert!(palette_open(&mut harness), "the palette has the focus");
    std::thread::sleep(crate::workspace::PEEK_HOLD);
    key_up(&mut harness);
    assert_eq!(mode(&mut harness), None);
    harness.keys("escape");
    assert!(!palette_open(&mut harness));

    // A press whose release got lost: once it went quiet, the next tap works again. A tap within
    // `PEEK_REPEAT_GAP` of the lost press still counts as its repeat; that is the accepted cost
    // of telling repeats apart without `is_held` (see `peek::REPEAT_GAP`), so it isn't tested.
    key_down(&mut harness, false);
    assert_eq!(mode(&mut harness), Some(ComparisonMode::Before));
    std::thread::sleep(crate::workspace::PEEK_REPEAT_GAP);
    harness.keys("\\");
    assert_eq!(mode(&mut harness), None);
}

/// On the CPU, so that it also runs where GPUI doesn't render with wgpu.
#[test]
#[ignore = "requires ROHDITOR_RAW"]
fn the_top_bottom_split_shows_the_before_above_the_edit() {
    let Some((first, _)) = scratch_photos("comparison-top-bottom") else {
        return;
    };
    let mut harness = Harness::start(WINDOW, || None);
    harness.with_session(|session, cx| session.open_file(first, cx));
    harness.wait_until("the developed preview", shown_on_the_cpu);
    let row = harness.find(EXPOSURE);
    let value = point(row.right() - px(20.0), row.center().y);
    harness.press(value, 1);
    harness.release(value);
    harness.keys("2 enter");
    assert_eq!(harness.exposure(), 2.0);
    harness.wait_until("the edited preview", shown_on_the_cpu);

    harness.keys("shift-y");
    assert_eq!(mode(&mut harness), Some(ComparisonMode::SplitTopBottom));
    let compared_on_the_cpu =
        |session: &Session| shown_on_the_cpu(session) && session.before_display().is_some();
    harness.wait_until("the before", compared_on_the_cpu);
    let viewport = harness.find("viewport");
    let divider = harness.find("comparison-divider");
    assert!(
        divider.size.width > viewport.size.width - px(2.0) && divider.size.height < px(4.0),
        "a line across the viewport: {divider:?}"
    );
    assert!((divider.center().y - viewport.center().y).as_f32().abs() < 2.0);
    let (before_label, after_label) = (
        harness.find("comparison-label:Before"),
        harness.find("comparison-label:After"),
    );
    assert!(before_label.bottom() < divider.top(), "the before is above");
    assert!(after_label.top() > divider.bottom(), "the edit is below");
    let (top, bottom) = top_and_bottom(&mut harness);
    let shot = harness.capture("comparison-top-bottom");
    assert!(
        brightness(&shot, top) + 20.0 < brightness(&shot, bottom),
        "the before above the divider is darker than the brightened edit"
    );

    // The divider follows a drag down, and nothing is rendered for it.
    let state = |harness: &mut Harness| {
        let revision = before_revision(harness);
        harness.with_session(|session, _| {
            let document = session.document().expect("open");
            (
                document.edits.revision(),
                document.preview.status.clone(),
                revision,
            )
        })
    };
    let rendering = state(&mut harness);
    let grab = divider.center();
    harness.press(grab, 1);
    harness.drag_to(grab + point(px(0.0), px(60.0)));
    harness.drag_to(grab + point(px(0.0), px(120.0)));
    harness.release(grab + point(px(0.0), px(120.0)));
    let split = harness.with_session(|session, _| session.comparison().split());
    assert!(split > 0.6, "the divider moved down: {split}");
    assert_eq!(state(&mut harness), rendering, "no render for a divider");
    let moved = harness.find("comparison-divider");
    assert!(((moved.center().y - grab.y).as_f32() - 120.0).abs() < 2.0);
    harness.capture("comparison-top-bottom-moved");

    // `y` turns the divider upright and keeps its place; pressing it again stops comparing.
    harness.keys("y");
    assert_eq!(mode(&mut harness), Some(ComparisonMode::Split));
    let upright = harness.find("comparison-divider");
    assert!(upright.size.height > upright.size.width);
    assert_eq!(
        harness.with_session(|session, _| session.comparison().split()),
        split
    );
    harness.keys("y");
    assert_eq!(mode(&mut harness), None);
    assert!(no_before_left(&mut harness));
}

fn compared_demosaic(harness: &mut Harness) -> Option<ComparedDemosaic> {
    harness.with_session(|session, _| session.document()?.compared_demosaic_state())
}

/// Choose `entry` in the comparison's menu.
fn choose(harness: &mut Harness, entry: &str) {
    harness.click("dropdown:compare");
    harness.click(&format!("menu:{entry}"));
}

#[test]
#[ignore = "requires a wgpu adapter and ROHDITOR_RAW"]
fn the_edit_is_compared_with_other_demosaic_methods() {
    let Some((first, _)) = scratch_photos("comparison-demosaic") else {
        return;
    };
    let mut harness = Harness::with_neural_model(WINDOW);
    harness.open(first);
    harness.with_session(|session, cx| {
        session.set_photo_demosaic(Some(DemosaicMethod::Amaze), cx);
    });
    harness.click("dropdown:compare");
    harness.capture("comparison-demosaic-menu");
    assert!(
        harness.lookup("menu:AMaZE").is_none(),
        "the edit's own method"
    );
    harness.click("menu:RCD");
    let shown = |session: &Session| {
        compared(session)
            && session
                .document()
                .and_then(OpenDocument::compared_demosaic_state)
                == Some(ComparedDemosaic::Shown)
    };
    for (mode, name) in [
        (ComparisonMode::Before, "before"),
        (ComparisonMode::Split, "split"),
        (ComparisonMode::SplitTopBottom, "split-top-bottom"),
        (ComparisonMode::SideBySide, "side-by-side"),
    ] {
        harness.with_session(|session, cx| session.toggle_comparison(mode, cx));
        harness.wait_until("the other method", shown);
        harness.find("comparison-label:Before");
        harness.capture(&format!("comparison-demosaic-{name}"));
    }
    harness.keys("secondary-1");
    harness.wait_until("both sides at 1:1", |session| {
        shown(session)
            && session.document().is_some_and(|document| {
                document
                    .preview
                    .source
                    .is_some_and(PreviewSource::is_source_scale)
            })
    });
    harness.capture("comparison-demosaic-1to1");

    // Another method takes the frame of the last one away until its own is there.
    choose(&mut harness, "Neural (model from Settings)");
    assert_eq!(
        compared_demosaic(&mut harness),
        Some(ComparedDemosaic::Developing)
    );
    assert!(harness.with_session(|session, _| session.before_display().is_none()));
    harness.capture("comparison-demosaic-developing");
    harness.wait_until("the neural method", shown);
    harness.capture("comparison-demosaic-neural");

    let method = |harness: &mut Harness| {
        harness.with_session(|session, _| session.document()?.edits.recipe().demosaic.clone())
    };
    choose(&mut harness, "Use this method (Neural)");
    assert_eq!(method(&mut harness), Some(DemosaicMethod::Neural));
    harness.keys("secondary-z");
    assert_eq!(method(&mut harness), Some(DemosaicMethod::Amaze));
}

/// Two installed models are listed by name, the edit keeps the one it names, and both are shown
/// next to each other.
#[test]
#[ignore = "requires a wgpu adapter and ROHDITOR_RAW"]
fn the_edit_is_compared_with_another_neural_model() {
    const OWN: &str = "Rohditor neural demosaic";
    const NIND: &str = "Raw Denoise NIND";
    let Some((first, _)) = scratch_photos("comparison-neural-models") else {
        return;
    };
    let config = scratch_config();
    let package = config.join("data/models/rawdenoise-nind");
    std::fs::create_dir_all(&package).expect("scratch");
    std::fs::write(package.join("config.json"), NIND_CONFIG).expect("the manifest");
    std::fs::copy(tiny_model(), package.join("model_bayer.onnx")).expect("the model");
    // Tall enough for the Detail section.
    let window = size(px(1440.0), px(1800.0));
    let gpu = device::engine_context;
    let mut harness = Harness::start_in(config, window, gpu, Some(&tiny_model()), None);
    harness.open(first);
    harness.wait_until("the identified models", |session| {
        session.demosaic_models().named().len() == 2
    });
    let named = |harness: &mut Harness| {
        harness.with_session(|session, _| {
            let method = session.document()?.edits.recipe().demosaic.clone()?;
            Some(method.neural_model()?.name.clone())
        })
    };

    harness.click("dropdown:photo-demosaic");
    harness.capture("neural-models-menu");
    harness.click(&format!("menu:{NIND}"));
    assert_eq!(named(&mut harness).as_deref(), Some(NIND));
    harness.wait_until("the named model", |session| {
        settled(session)
            && session.document().is_some_and(|document| {
                (document.preview.diagnostics)
                    .is_some_and(|shown| shown.worker.algorithm == DemosaicAlgorithm::Neural)
            })
    });
    assert_eq!(harness.lookup("demosaic-problem"), None);

    harness.click("dropdown:compare");
    harness.capture("comparison-neural-models-menu");
    assert_eq!(
        harness.lookup(&format!("menu:{NIND}")),
        None,
        "the edit's own model"
    );
    harness.click(&format!("menu:{OWN}"));
    harness.with_session(|session, cx| session.toggle_comparison(ComparisonMode::Split, cx));
    harness.wait_until("the other model", |session| {
        compared(session)
            && (session.document()).and_then(OpenDocument::compared_demosaic_state)
                == Some(ComparedDemosaic::Shown)
    });
    harness.capture("comparison-neural-models-split");
    harness.keys("y");

    // Removed, it stays the edit's model, and no other one takes its place.
    harness.with_session(|session, cx| session.remove_model("rawdenoise-nind".to_owned(), cx));
    harness.wait_until("the fallback", |session| {
        settled(session)
            && session.document().is_some_and(|document| {
                (document.preview.diagnostics)
                    .is_some_and(|shown| shown.worker.algorithm == DemosaicAlgorithm::Amaze)
            })
    });
    harness.find("demosaic-problem");
    assert_eq!(named(&mut harness).as_deref(), Some(NIND));
    harness.click("dropdown:photo-demosaic");
    harness.find(&format!("menu:{NIND} (not installed)"));
    harness.capture("neural-models-missing");
}
