//! The before/after comparison: split, side by side and the reference that follows the edit.

use rohditor_engine::view::ComparisonMode;

use super::*;

/// The reference is shown and nothing is rendering any more.
fn compared(session: &Session) -> bool {
    settled(session)
        && session.reference_display().is_some()
        && session
            .document()
            .and_then(|document| document.comparison.as_ref())
            .is_some_and(|comparison| comparison.is_current())
}

fn reference_revision(harness: &mut Harness) -> Option<u64> {
    harness.with_session(|session, _| {
        let comparison = session.document()?.comparison.as_ref()?;
        comparison.request().map(|request| request.revision)
    })
}

fn mode(harness: &mut Harness) -> Option<ComparisonMode> {
    harness.with_session(|session, _| session.comparison().mode())
}

#[test]
#[ignore = "requires a wgpu adapter and ROHDITOR_RAW"]
fn the_split_compares_the_edit_with_its_default_development() {
    let Some((mut harness, _, second)) = opened("comparison") else {
        return;
    };
    // Brighten the edit, so that the sides differ.
    let row = harness.find(EXPOSURE);
    let value = point(row.right() - px(20.0), row.center().y);
    harness.press(value, 1);
    harness.release(value);
    harness.keys("2 enter");
    assert_eq!(harness.exposure(), 2.0);
    harness.wait_until("the edited preview", settled);

    harness.keys("y");
    assert_eq!(mode(&mut harness), Some(ComparisonMode::Split));
    harness.wait_until("the reference", compared);
    let (reference, edit) = harness.with_session(|session, _| {
        let size = |display: &Display| (display.width, display.height);
        (
            session.reference_display().map(size),
            session.display().map(size),
        )
    });
    assert_eq!(reference, edit, "both images line up");

    let photo = photo(&mut harness);
    let left = photo.center() - point(photo.size.width / 4.0, px(0.0));
    let right = photo.center() + point(photo.size.width / 4.0, px(0.0));
    let shot = harness.capture("comparison-split");
    assert!(
        brightness(&shot, left) + 20.0 < brightness(&shot, right),
        "the reference left of the divider is darker than the brightened edit"
    );

    // An edit of the development leaves the reference alone.
    let revision = reference_revision(&mut harness);
    harness.keys("ctrl-z");
    harness.wait_until("the undone edit", compared);
    assert_eq!(reference_revision(&mut harness), revision);
    harness.keys("ctrl-shift-z");
    harness.wait_until("the redone edit", compared);

    // The divider follows a drag.
    let divider = harness.find("comparison-divider").center();
    harness.press(divider, 1);
    harness.drag_to(divider + point(px(150.0), px(0.0)));
    harness.release(divider + point(px(150.0), px(0.0)));
    let split = harness.with_session(|session, _| session.comparison().split());
    assert!(split > 0.55, "the divider moved right: {split}");
    let shot = harness.capture("comparison-split-moved");
    assert!(brightness(&shot, photo.center()) + 20.0 < brightness(&shot, right));

    // Side by side, both images are zoomed together.
    harness.keys("shift-y");
    assert_eq!(mode(&mut harness), Some(ComparisonMode::SideBySide));
    let viewport = harness.find("viewport");
    harness.scroll(viewport.center(), point(px(0.0), px(200.0)));
    harness.wait_until("the zoomed comparison", compared);
    harness.capture("comparison-side-by-side");
    assert!(harness.with_session(|session, _| {
        session
            .document()
            .is_some_and(|document| !document.preview.view.is_fit())
    }));

    // The mode stays for the next photo.
    harness.open(second);
    harness.wait_until("the next photo's reference", compared);
    assert_eq!(mode(&mut harness), Some(ComparisonMode::SideBySide));

    // Source 1:1 is not compared.
    harness.keys("ctrl-1");
    assert_eq!(mode(&mut harness), None);
    assert!(harness.with_session(|session, _| {
        session.reference_display().is_none()
            && session
                .document()
                .is_some_and(|document| document.comparison.is_none())
    }));
}

#[test]
#[ignore = "requires a wgpu adapter and ROHDITOR_RAW"]
fn the_cpu_renders_the_reference_through_the_worker() {
    let Some((first, _)) = scratch_photos("comparison-cpu") else {
        return;
    };
    let mut harness = Harness::start(WINDOW, || None);
    harness.with_session(|session, cx| session.open_file(first, cx));
    let shown = |session: &Session| {
        session.document().is_some_and(|document| {
            document.preview.status.is_none()
                && document.edits.recipe().rendering.camera_tone.is_some()
                && document.preview.histogram_revision == Some(document.edits.revision())
                && document
                    .comparison
                    .as_ref()
                    .is_none_or(|comparison| comparison.is_current())
        })
    };
    harness.wait_until("the developed preview", shown);
    harness.keys("y");
    harness.wait_until("the reference", shown);
    let (reference, edit) = harness.with_session(|session, _| {
        let source = |document: &rohditor_engine::open_document::OpenDocument| {
            document
                .comparison
                .as_ref()
                .and_then(|c| c.preview().source)
        };
        let document = session.document().expect("open");
        (source(document), document.preview.source)
    });
    assert!(reference.is_some_and(|source| !source.is_gpu()));
    assert_eq!(
        reference, edit,
        "the same development path, without edits both look alike"
    );
    let shot = harness.capture("comparison-cpu");
    let photo = photo(&mut harness);
    let left = photo.center() - point(photo.size.width / 4.0, px(0.0));
    let right = photo.center() + point(photo.size.width / 4.0, px(0.0));
    // An unedited photo is its own reference: both sides match.
    assert!((brightness(&shot, left) - brightness(&shot, right)).abs() < 40.0);
    assert!(harness.with_session(|session, _| session.reference_display().is_some()));
}
