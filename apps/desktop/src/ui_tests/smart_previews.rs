//! Writing the smart previews of a whole folder, from the menu to the result in the status bar.

use rohditor_engine::smart_previews::FolderSummary;
use rohditor_sidecar::marks::PickFlag;
use rohditor_sidecar::{PhotoId, update_marks};

use super::headroom::write_ramp_dng;
use super::presets::type_text;
use super::*;
use crate::session::FolderPreviews;

/// The empty folder `Trip` with the subfolder `Day`.
fn scratch_trip(name: &str) -> PathBuf {
    let folder = std::env::temp_dir().join(format!("rohditor-desktop-folder-previews-{name}"));
    drop(std::fs::remove_dir_all(&folder));
    let trip = folder.join("Trip");
    std::fs::create_dir_all(trip.join("Day")).expect("scratch folders");
    trip
}

fn wait_for_end(harness: &mut Harness) -> FolderSummary {
    harness.wait_until("the smart previews", |session| {
        !session.writing_folder_previews()
    });
    harness.draw();
    harness.with_session(|session, _| match session.folder_previews() {
        Some(FolderPreviews::Ended(Ok(summary))) => summary.clone(),
        other => panic!("no result: {other:?}"),
    })
}

#[test]
#[ignore = "requires a wgpu adapter"]
fn a_folder_gets_its_smart_previews_from_the_menu_or_the_palette() {
    let trip = scratch_trip("menu");
    let photos = ["A.dng", "Rejected.dng", "Day/B.dng"].map(|name| trip.join(name));
    for photo in &photos {
        write_ramp_dng(photo, 256, 192, 1.0);
    }
    std::fs::write(trip.join("Damaged.arw"), "not a photo").expect("scratch file");
    update_marks(&PhotoId::original(&photos[1]), |mut marks| {
        marks.flag = PickFlag::Rejected;
        marks
    })
    .expect("reject");
    let written = |photo: &PathBuf| photo.with_extension("dng.rohsmart").exists();

    // The setting is off, as by default.
    let mut harness = Harness::new();
    harness.open_folder(&trip);
    harness.right_click("folder:Trip");
    harness.draw();
    harness.capture("smart-previews-menu");
    harness.click("menu:Write Smart Previews");
    harness.find("smart-previews-status");
    let summary = wait_for_end(&mut harness);
    assert_eq!((summary.total, summary.written), (4, 2));
    assert_eq!((summary.rejected, summary.failed.len()), (1, 1));
    assert_eq!(photos.each_ref().map(written), [true, false, true]);
    harness.find("smart-previews-status");
    harness.capture("smart-previews-done");
    harness.click("button:dismiss-smart-previews");
    assert_eq!(harness.lookup("smart-previews-status"), None);

    // The folder shown, a second time.
    harness.keys("secondary-shift-p");
    type_text(&mut harness, "write smart previews");
    harness.draw();
    harness.keys("enter");
    let summary = wait_for_end(&mut harness);
    assert_eq!((summary.written, summary.up_to_date), (0, 2));
}

#[test]
#[ignore = "requires a wgpu adapter"]
fn the_status_bar_cancels_the_smart_previews_of_a_folder() {
    let trip = scratch_trip("cancel");
    for name in ["A.dng", "B.dng", "C.dng"] {
        // Large enough to still be at it when the button is clicked.
        write_ramp_dng(&trip.join(name), 3000, 2000, 1.0);
    }
    let mut harness = Harness::new();
    harness.open_folder(&trip);
    harness.right_click("folder:Trip");
    harness.draw();
    harness.click("menu:Write Smart Previews");
    harness.wait_until("the photos to be found", |session| {
        matches!(
            session.folder_previews(),
            Some(FolderPreviews::Running { total: Some(3), .. })
        )
    });
    harness.draw();
    harness.capture("smart-previews-running");
    harness.click("button:cancel-smart-previews");
    let summary = wait_for_end(&mut harness);
    assert!(summary.cancelled);
    assert!(summary.done() < 3);
    harness.capture("smart-previews-cancelled");
}
