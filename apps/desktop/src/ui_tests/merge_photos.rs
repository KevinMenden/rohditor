//! Merging the selected photos, from the menu to the merged photo.

use super::files::{open_photo, scratch_tree};
use super::*;
use rohditor_core::write_dng_file;
use rohditor_raw::{RawDecoder as _, RawlerDecoder};

/// Opens the merge dialog on `first` and `second` from the gallery, and waits for its check.
fn open_dialog(harness: &mut Harness, folder: &Path, first: &str, second: &str) {
    harness.open_folder(folder);
    harness.keys("g");
    harness.click(&format!("thumbnail:{first}"));
    harness.click_secondary(&format!("thumbnail:{second}"));
    harness.right_click(&format!("thumbnail:{second}"));
    harness.click("menu:Merge Photos…");
    harness.find("merge-dialog");
}

#[test]
#[ignore = "requires a wgpu adapter"]
fn photos_that_cannot_be_merged_are_refused_with_the_reason() {
    let trip = scratch_tree("merge-refused");
    let mut harness = Harness::new();
    open_dialog(&mut harness, &trip, "a.arw", "c.arw");
    harness.cx.run_until_parked();

    // Neither file is a photo.
    harness.find("merge-check");
    assert_eq!(harness.lookup("button:accept"), None);
    harness.keys("enter");
    assert!(harness.with_session(|session, _| session.merge().is_none()));
    harness.capture("merge-photos-refused");
    harness.click("button:cancel");
    assert_eq!(harness.lookup("merge-dialog"), None);
}

#[test]
#[ignore = "requires a wgpu adapter"]
fn one_photo_is_not_enough_to_merge() {
    let trip = scratch_tree("merge-one");
    let mut harness = Harness::new();
    harness.open_folder(&trip);
    harness.keys("g");
    harness.click("thumbnail:a.arw");
    harness.right_click("thumbnail:a.arw");
    harness.find("menu:Export Selection…");
    assert_eq!(harness.lookup("menu:Merge Photos…"), None);
}

#[test]
#[ignore = "requires a wgpu adapter and ROHDITOR_RAW"]
fn the_merged_photo_has_the_latest_edits_of_the_base_and_opens_from_the_notification() {
    let Some((mut harness, first, _)) = opened("merge") else {
        return;
    };
    let start = harness.find(EXPOSURE).center();
    harness.press(start, 1);
    harness.drag_to(start + point(px(40.0), px(0.0)));
    harness.release(start + point(px(40.0), px(0.0)));
    let exposure = harness.exposure();
    assert_ne!(exposure, 0.0);

    let folder = first.parent().expect("a folder").to_owned();
    open_dialog(&mut harness, &folder, "A.ARW", "B.ARW");
    harness.cx.run_until_parked();
    harness.find("choice:merge-base:Sharpest");
    harness.click("choice:merge-base:A.ARW");
    harness.click("choice:merge-strength:High");
    harness.capture("merge-photos-dialog");
    harness.click("button:accept");
    harness.find("merge-status");
    harness.capture("merge-photos-running");
    harness.wait_until("the merge to end", |session| session.merge().is_none());

    let merged = folder.join("A-merged.dng");
    assert!(merged.exists());
    let library = merged.clone();
    harness.wait_for_library("the merged photo in the library", |shown| {
        shown
            .position(&rohditor_sidecar::PhotoId::original(&library))
            .is_some()
    });
    harness.find("thumbnail:A-merged.dng");
    harness.capture("merge-photos-done");

    harness.click("button:toast-action");
    assert_eq!(open_photo(&mut harness), Some(merged));
    harness.wait_until("the merged photo to be developed", |session| {
        session.display().is_some_and(Display::is_developed) && session.preview_settled()
    });
    assert_eq!(harness.exposure(), exposure);
    harness.capture("merge-photos-opened");
}

/// Writes `raw` as a DNG taken with `stops` more or less light.
fn write_exposed(raw: &Path, dng: &Path, stops: i32) {
    let mut frame = RawlerDecoder::default().decode(raw).expect("the photo");
    let black = frame.info.black_levels.values[0];
    let white = frame.info.white_levels[0];
    let expose = |sample: &u16| {
        let light = (f32::from(*sample) - black) * (stops as f32).exp2();
        (black + light).clamp(0.0, white) as u16
    };
    frame.mosaic = frame.mosaic.iter().map(expose).collect();
    let time = frame.info.capture.exposure_time.as_mut().expect("a time");
    if stops > 0 {
        time.numerator <<= stops;
    } else {
        time.denominator <<= -stops;
    }
    write_dng_file(dng, &frame, None, false).expect("write the photo");
}

#[test]
#[ignore = "requires a wgpu adapter and ROHDITOR_RAW"]
fn photos_of_different_exposures_are_merged_into_an_hdr_photo() {
    let Some((first, _)) = scratch_photos("merge-hdr") else {
        return;
    };
    let folder = first.parent().expect("a folder").to_owned();
    write_exposed(&first, &folder.join("dark.dng"), -2);
    write_exposed(&first, &folder.join("middle.dng"), 0);
    let mut harness = Harness::new();
    open_dialog(&mut harness, &folder, "dark.dng", "middle.dng");
    harness.cx.run_until_parked();
    harness.find("choice:merge-base:Middle exposure");
    assert_eq!(harness.lookup("choice:merge-strength:High"), None);
    harness.capture("merge-photos-hdr");

    // They cannot be averaged, and the dialog says why.
    harness.click("choice:merge-mode:Less noise");
    harness.find("merge-check");
    assert_eq!(harness.lookup("button:accept"), None);
    harness.capture("merge-photos-hdr-less-noise");
    harness.click("choice:merge-mode:HDR");
    assert_eq!(harness.lookup("merge-check"), None);

    harness.click("choice:merge-base:middle.dng");
    harness.click("button:accept");
    harness.wait_until("the merge to end", |session| session.merge().is_none());
    let merged = RawlerDecoder::default()
        .probe(&folder.join("middle-merged.dng"))
        .expect("the merged photo");
    let stops = merged.baseline_exposure.expect("a baseline exposure");
    assert!((stops - 2.0).abs() < 0.1, "{stops}");
}

#[test]
#[ignore = "requires a wgpu adapter and ROHDITOR_RAW"]
fn a_cancelled_merge_leaves_no_file() {
    let Some((first, _)) = scratch_photos("merge-cancel") else {
        return;
    };
    let folder = first.parent().expect("a folder").to_owned();
    let mut harness = Harness::new();
    open_dialog(&mut harness, &folder, "A.ARW", "B.ARW");
    harness.cx.run_until_parked();
    harness.click("button:accept");
    harness.click("button:cancel-merge");
    harness.wait_until("the merge to end", |session| session.merge().is_none());
    harness.draw();
    assert_eq!(harness.lookup("merge-status"), None);
    assert_eq!(harness.lookup("toast"), None);
    assert!(!folder.join("A-merged.dng").exists());
}
