//! The notice about the other versions of the open photo's edit, and the choice between them.

use rohditor_sidecar::photo_metadata::PhotoMetadata;
use rohditor_sidecar::{
    PhotoId, load_photo_metadata, load_recipe, save_recipe, update_photo_metadata,
};

use super::*;

const NOTICE: &str = "version-notice";
const USE_OTHER: &str = "button:use-other-version";
const KEEP_THIS: &str = "button:keep-this-version";

/// Another edit beside `photo`, as the OneDrive client for Linux leaves it.
fn add_conflict_file(photo: &Path, exposure_ev: f32) -> PathBuf {
    let elsewhere = tempfile::tempdir().expect("scratch folder");
    let other = PhotoId::original(elsewhere.path().join("A.ARW"));
    let mut recipe = load_recipe(&PhotoId::original(photo))
        .expect("the sidecar loads")
        .expect("the photo was edited");
    recipe.light.exposure_ev = exposure_ev;
    let written = save_recipe(&other, &recipe).expect("the other edit is written");
    update_photo_metadata(&other, |_| PhotoMetadata {
        title: "theirs".to_owned(),
        ..PhotoMetadata::default()
    })
    .expect("the other title is written");
    let theirs = photo.with_file_name("A.ARW-laptop-safeBackup-0001.rohdit");
    std::fs::copy(written, &theirs).expect("the conflict file");
    theirs
}

fn others(session: &Session) -> usize {
    let document = session.document().expect("a photo is open");
    document.conflict_copies()
}

#[test]
#[ignore = "requires a wgpu adapter and ROHDITOR_RAW"]
fn the_user_compares_the_versions_and_keeps_one() {
    let window = size(px(1440.0), px(1900.0));
    let Some((mut harness, first, _)) = opened_in(window, "conflict-copies") else {
        return;
    };
    let photo = PhotoId::original(&first);
    let start = harness.find(EXPOSURE).center();
    harness.press(start, 1);
    harness.drag_to(start + point(px(20.0), px(0.0)));
    harness.release(start + point(px(20.0), px(0.0)));
    let mine = harness.exposure();
    harness.keys("secondary-s");
    harness.wait_until("the save", |session| {
        session.document().is_some_and(|open| !open.is_dirty())
    });
    assert_eq!(harness.lookup(NOTICE), None);

    let theirs = add_conflict_file(&first, -1.5);
    harness.wait_until("the notice", |session| others(session) == 1);
    harness.wait_until("the preview", Session::preview_settled);
    harness.find(NOTICE);
    harness.capture("conflict-copy-notice");
    assert_eq!(harness.exposure(), mine, "nothing changes by itself");

    // The title that is still being typed belongs to the first version.
    harness.click("section:Metadata");
    harness.draw();
    harness.click("metadata:Title");
    harness.keys("m i n e");
    let title = || {
        load_photo_metadata(&photo)
            .expect("the sidecar loads")
            .title
    };

    // There and back, and there again.
    for expected in [-1.5, mine, -1.5] {
        harness.click(USE_OTHER);
        assert_eq!(harness.exposure(), expected);
        let expected_title = if expected == mine { "mine" } else { "theirs" };
        assert_eq!(title(), expected_title);
        harness.find(NOTICE);
        // File times can be too coarse to order quick writes.
        std::thread::sleep(Duration::from_millis(20));
    }
    assert!(!theirs.exists(), "it is the photo's sidecar now");
    harness.wait_until("the preview", Session::preview_settled);
    harness.capture("conflict-copy-other-version");

    // The field shows the title of the version in use.
    harness.click("metadata:Title");
    harness.keys("end 2 enter");
    assert_eq!(title(), "theirs2");

    harness.click(KEEP_THIS);
    assert_eq!(harness.lookup(NOTICE), None);
    assert_eq!(harness.lookup("toast"), None);
    let kept = load_recipe(&photo).expect("the sidecar loads");
    assert_eq!(kept.expect("an edit").light.exposure_ev, -1.5);
    let copies = rohditor_sidecar::list_conflict_copies(&photo).expect("the folder is listed");
    assert!(copies.is_empty());
}
