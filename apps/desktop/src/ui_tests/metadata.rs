//! The Metadata section of the develop panel. It needs no real photos.

use rohditor_sidecar::photo_metadata::PhotoMetadata;
use rohditor_sidecar::xmp;

use super::files::{open_photo, scratch_tree};
use super::search::populate_index;
use super::*;

/// The folder shown, with `a.arw` open and the section unfolded.
fn shown_section(name: &str) -> (Harness, PathBuf) {
    let trip = scratch_tree(name);
    let mut harness = Harness::new();
    unfold(&mut harness, &trip);
    (harness, trip)
}

fn unfold(harness: &mut Harness, folder: &Path) {
    harness.open_folder(folder);
    assert_eq!(harness.lookup("section:Metadata"), None, "no photo is open");
    harness.click("thumbnail:a.arw");
    harness.draw();
    harness.click("section:Metadata");
    harness.draw();
}

fn saved(photo: &Path) -> PhotoMetadata {
    rohditor_sidecar::load_photo_metadata(&rohditor_sidecar::PhotoId::original(photo))
        .expect("readable metadata")
}

fn keywords(photo: &Path) -> Vec<String> {
    saved(photo).keywords.unwrap_or_default()
}

fn has_sidecar(photo: &Path) -> bool {
    rohditor_sidecar::sidecar_path(&rohditor_sidecar::PhotoId::original(photo))
        .expect("sidecar path")
        .exists()
}

#[test]
#[ignore = "requires a wgpu adapter"]
fn a_field_is_saved_when_it_is_left_and_shown_again() {
    let (mut harness, trip) = shown_section("metadata-single");
    let [a, b] = ["a.arw", "b.arw"].map(|name| trip.join(name));

    harness.click("metadata:Title");
    harness.keys("d a w n");
    assert!(!has_sidecar(&a), "still typing");
    harness.keys("tab");
    assert_eq!(saved(&a).title, "dawn");
    harness.keys("l o w shift-enter t i d e enter");
    assert_eq!(saved(&a).caption, "low\ntide");

    // Opening another photo saves for the one that was open.
    harness.click("metadata:Creator");
    harness.keys("k i m");
    harness.click("thumbnail:b.arw");
    harness.draw();
    assert_eq!(open_photo(&mut harness), Some(b.clone()));
    assert_eq!(saved(&a).creator, "kim");
    assert!(!has_sidecar(&b), "nothing was typed for it");

    // Escape drops what is typed.
    harness.click("metadata:Title");
    harness.keys("x escape");
    assert!(!has_sidecar(&b));

    harness.click("thumbnail:a.arw");
    harness.draw();
    harness.capture("metadata-single");
    harness.click("metadata:Title");
    harness.keys("end 2 enter");
    let metadata = saved(&a);
    assert_eq!(metadata.title, "dawn2", "the field had the saved title");
    assert_eq!(metadata.caption, "low\ntide");
}

#[test]
#[ignore = "requires a wgpu adapter"]
fn a_change_goes_to_all_selected_photos_and_keeps_what_differs() {
    let trip = scratch_tree("metadata-several");
    let [a, b, c] = ["a.arw", "b.arw", "c.arw"].map(|name| trip.join(name));
    for (photo, title, keyword) in [(&a, "Dawn", "heron"), (&b, "Dusk", "gull")] {
        rohditor_sidecar::update_photo_metadata(
            &rohditor_sidecar::PhotoId::original(photo),
            |_| PhotoMetadata {
                title: title.to_owned(),
                keywords: Some(vec!["sea".to_owned(), keyword.to_owned()]),
                ..PhotoMetadata::default()
            },
        )
        .expect("describe");
    }
    let mut harness = Harness::new();
    harness.open_folder(&trip);
    harness.click("thumbnail:a.arw");
    harness.click_secondary("thumbnail:b.arw");
    harness.draw();
    harness.click("section:Metadata");
    harness.draw();
    harness.find("metadata-note:1");
    harness.capture("metadata-several");

    harness.click("metadata:Creator");
    harness.keys("k i m tab");
    harness.click("metadata:Keywords");
    harness.keys("end , b e a c h tab");
    for (photo, title, keyword) in [(&a, "Dawn", "heron"), (&b, "Dusk", "gull")] {
        let metadata = saved(photo);
        assert_eq!((&*metadata.title, &*metadata.creator), (title, "kim"));
        assert_eq!(keywords(photo), ["sea", keyword, "beach"]);
    }
    assert!(!has_sidecar(&c));

    // Emptying the field takes away only the keywords it showed.
    harness.click("metadata:Keywords");
    harness.keys("secondary-a backspace enter");
    assert_eq!(keywords(&a), ["heron"]);
    assert_eq!(keywords(&b), ["gull"]);
}

#[test]
#[ignore = "requires a wgpu adapter"]
fn keywords_are_completed_and_written_to_the_xmp_sidecar_when_asked() {
    let trip = scratch_tree("metadata-keywords");
    let [a, b] = ["a.arw", "b.arw"].map(|name| trip.join(name));
    let config = scratch_config();
    populate_index(&config, &trip);
    let mut harness = Harness::start_in(config, WINDOW, device::engine_context, None, None);
    unfold(&mut harness, &trip);
    harness.click("metadata:Keywords");
    harness.keys("h e r o n , s e a enter");
    assert_eq!(keywords(&a), ["heron", "sea"]);
    assert!(xmp::existing_paths(&a).is_empty(), "the setting is off");
    harness.wait_for_library("the index", |library| {
        let known = &library.index_state().facets.keywords;
        ["heron", "sea"]
            .iter()
            .all(|keyword| known.iter().any(|one| one == keyword))
    });

    harness.with_session(|session, cx| {
        session.change_settings(|settings| settings.set_write_xmp_sidecars(true), cx);
    });
    harness.click("thumbnail:b.arw");
    harness.draw();
    harness.click("metadata:Keywords");
    harness.keys("h");
    harness.draw();
    harness.find("keyword-suggestion:heron");
    harness.capture("metadata-completion");
    // The first Escape closes the list only.
    harness.keys("escape");
    harness.draw();
    assert_eq!(harness.lookup("keyword-suggestions"), None);
    harness.keys("e down enter s e");
    harness.draw();
    assert!(!has_sidecar(&b), "completing does not save yet");
    harness.click("keyword-suggestion:sea");
    assert!(!has_sidecar(&b), "the click left the field focused");
    harness.keys("b enter");
    assert_eq!(keywords(&b), ["heron", "sea", "b"]);
    let (_, written) = xmp::read_beside(&b).expect("an XMP sidecar");
    assert_eq!(written.keywords, ["heron", "sea", "b"]);
}

#[test]
#[ignore = "requires a wgpu adapter"]
fn metadata_that_cannot_be_read_is_not_offered_for_editing() {
    let trip = scratch_tree("metadata-broken");
    let photo = trip.join("a.arw");
    let sidecar = rohditor_sidecar::sidecar_path(&rohditor_sidecar::PhotoId::original(&photo))
        .expect("sidecar path");
    std::fs::write(&sidecar, b"not json").expect("break the sidecar");
    let mut harness = Harness::new();
    harness.open_folder(&trip);
    harness.click("thumbnail:a.arw");
    harness.draw();
    harness.click("section:Metadata");
    harness.draw();
    harness.find("metadata-error");
    assert_eq!(harness.lookup("metadata:Title"), None);
    assert_eq!(std::fs::read(&sidecar).expect("still there"), b"not json");
}
