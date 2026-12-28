//! Subfolders, and what happens when they or their photos are renamed or moved.

use super::*;

const DIR: &str = "2026/wedding";
const EDIT: &str = "2026/wedding/a.ARW.rohdit";
const PREVIEW: &str = "2026/wedding/a.ARW.rohsmart";
const LUT: &str = "2026/wedding/0a.rohlut";

impl Phone {
    fn photo_in(&self, folder: &str) -> PhotoId {
        PhotoId::original(self.path(folder).join("a.ARW"))
    }

    fn expose(&self, folder: &str, exposure_ev: f32) {
        let photo = self.photo_in(folder);
        let mut recipe = load_recipe(&photo).unwrap().unwrap_or_default();
        recipe.light.exposure_ev = exposure_ev;
        save_recipe(&photo, &recipe).unwrap();
    }

    fn exposure(&self, path: &str) -> f32 {
        look(&self.read(path).unwrap()).0
    }
}

/// A phone and a cloud with an edited photo and its LUT in `2026/wedding`.
fn wedding() -> (Phone, MemoryStorage) {
    let (mut phone, cloud) = (Phone::new(), MemoryStorage::default());
    cloud.put(EDIT, &sidecar(10, 0.0, 1.0));
    cloud.put(PREVIEW, b"preview");
    cloud.put(LUT, b"film");
    phone.sync(&cloud);
    assert_eq!(phone.names(), [LUT, EDIT, PREVIEW]);
    (phone, cloud)
}

#[test]
fn the_folders_of_the_cloud_are_on_the_device() {
    let (mut phone, cloud) = wedding();
    cloud.put("2026/a.ARW.rohdit", &sidecar(10, 1.0, 1.0));
    cloud.put("a.ARW.rohdit", &sidecar(10, 2.0, 1.0));
    phone.sync(&cloud);
    assert_eq!(phone.exposure("a.ARW.rohdit"), 2.0);
    assert_eq!(phone.exposure("2026/a.ARW.rohdit"), 1.0);
    assert_eq!(phone.exposure(EDIT), 0.0);

    // Edits and new files go back to their folders.
    phone.expose("2026", -1.0);
    phone.write("2026/wedding/b.ARW.rohdit", &rated(10, 2));
    assert_eq!(
        phone.pending(&cloud),
        ["2026/a.ARW.rohdit", "2026/wedding/b.ARW.rohdit"]
    );
    let report = phone.sync(&cloud);
    assert_eq!(
        report.pushed,
        ["2026/a.ARW.rohdit", "2026/wedding/b.ARW.rohdit"]
    );
    assert_eq!(
        cloud.contents("2026/a.ARW.rohdit"),
        phone.read("2026/a.ARW.rohdit")
    );
    assert_eq!(cloud.names(), phone.names());
}

#[test]
fn a_conflict_in_a_subfolder_keeps_both_edits_there() {
    let (mut phone, cloud) = wedding();
    phone.expose(DIR, 0.5);
    cloud.put(EDIT, &sidecar(FUTURE, 1.0, 1.0));
    let report = phone.sync(&cloud);
    let copy = "2026/wedding/a.ARW.conflict-phone.rohdit";
    assert_eq!(report.conflict_copies, [copy]);
    assert_eq!(phone.exposure(EDIT), 1.0);
    assert_eq!(phone.exposure(copy), 0.5);
    assert_eq!(cloud.contents(copy), phone.read(copy));
}

#[test]
fn a_renamed_folder_keeps_unpushed_edits_and_is_not_downloaded_again() {
    let (mut phone, cloud) = wedding();
    phone.expose(DIR, 0.5);
    // A virtual copy that the cloud has never had.
    let copy = rohditor_sidecar::create_copy(&phone.photo_in(DIR)).unwrap();
    cloud.move_folder(&cloud.folder("2026").unwrap(), "Trips/26");

    let reads = cloud.reads();
    let report = phone.try_sync(&cloud).unwrap();
    assert!(report.conflict_copies.is_empty() && report.previews.is_empty());
    // Only the LUT, which is small.
    assert_eq!(cloud.reads() - reads, 1);
    let moved = [
        "Trips/26/wedding/0a.rohlut",
        "Trips/26/wedding/a.ARW.copy-2.rohdit",
        "Trips/26/wedding/a.ARW.rohdit",
        "Trips/26/wedding/a.ARW.rohsmart",
    ];
    assert_eq!(phone.names(), moved);
    assert_eq!(cloud.names(), moved);
    assert_eq!(phone.exposure(moved[2]), 0.5);
    assert_eq!(cloud.contents(moved[2]), phone.read(moved[2]));
    assert!(!copy.sidecar_path().unwrap().exists());
    phone.sync(&cloud);
}

#[test]
fn a_moved_photo_takes_its_first_edit_along() {
    let (mut phone, cloud) = (Phone::new(), MemoryStorage::default());
    let preview = cloud.put(PREVIEW, b"preview");
    phone.sync(&cloud);
    phone.expose(DIR, 0.5);
    cloud.rename(&preview, "best/renamed.ARW.rohsmart");

    phone.sync(&cloud);
    let moved = ["best/renamed.ARW.rohdit", "best/renamed.ARW.rohsmart"];
    assert_eq!(phone.names(), moved);
    assert_eq!(cloud.names(), moved);
    assert_eq!(phone.exposure(moved[0]), 0.5);
}

#[test]
fn a_first_edit_meets_the_one_that_moved_with_the_photo() {
    let (mut phone, cloud) = (Phone::new(), MemoryStorage::default());
    let preview = cloud.put(PREVIEW, b"preview");
    phone.sync(&cloud);
    phone.expose(DIR, 0.5);
    // The desktop edited it too, and then moved it.
    cloud.rename(&preview, "best/a.ARW.rohsmart");
    cloud.put("best/a.ARW.rohdit", &sidecar(FUTURE, 1.0, 1.0));

    let report = phone.sync(&cloud);
    assert_eq!(report.conflict_copies, ["best/a.ARW.conflict-phone.rohdit"]);
    assert_eq!(phone.exposure("best/a.ARW.rohdit"), 1.0);
    assert_eq!(phone.exposure("best/a.ARW.conflict-phone.rohdit"), 0.5);
}

#[test]
fn a_deleted_folder_takes_all_but_unpushed_edits() {
    let (mut phone, cloud) = wedding();
    cloud.put("2026/wedding/b.ARW.rohdit", &sidecar(10, 1.0, 1.0));
    phone.sync(&cloud);
    phone.expose(DIR, 0.5);
    cloud.remove(&cloud.folder("2026").unwrap());

    phone.sync(&cloud);
    // The edit is in the cloud again, in a new folder of the same name.
    assert_eq!(phone.names(), [EDIT]);
    assert_eq!(cloud.names(), [EDIT]);
    assert_eq!(phone.exposure(EDIT), 0.5);
}

#[test]
fn a_folder_that_is_moved_in_or_out_brings_or_takes_its_files() {
    let (mut phone, cloud) = wedding();
    let party = cloud.move_folder_in("party", &[("a.ARW.rohdit", &rated(10, 3))]);
    phone.sync(&cloud);
    assert_eq!(phone.read("party/a.ARW.rohdit").unwrap(), rated(10, 3));

    cloud.move_folder_out(&party);
    cloud.move_folder_out(&cloud.folder("2026").unwrap());
    phone.sync(&cloud);
    assert_eq!(phone.names(), [""; 0]);
    assert_eq!(cloud.names(), [""; 0]);
}

#[test]
fn hidden_folders_and_names_that_lead_out_are_not_synced() {
    let (mut phone, cloud) = wedding();
    cloud.put(".thumbnails/a.ARW.rohsmart", b"small");
    cloud.move_folder_in("..", &[("a.ARW.rohdit", &rated(10, 1))]);
    phone.sync(&cloud);
    assert_eq!(phone.names(), [LUT, EDIT, PREVIEW]);
    assert!(
        !phone
            .folder
            .path()
            .parent()
            .unwrap()
            .join("a.ARW.rohdit")
            .exists()
    );

    // A folder that is hidden later is as good as gone.
    cloud.move_folder(&cloud.folder(DIR).unwrap(), "2026/.wedding");
    phone.sync(&cloud);
    assert_eq!(phone.names(), [""; 0]);
}

#[test]
fn an_interrupted_move_is_finished_by_the_next_sync() {
    let (mut phone, cloud) = wedding();
    phone.expose(DIR, 0.5);
    cloud.move_folder(&cloud.folder(DIR).unwrap(), "2026/party");
    // Only what was saved on the way is left, while the files have moved.
    phone.saved = RefCell::new(phone.state.clone());
    phone.try_sync(&cloud).unwrap();
    phone.state = phone.saved.take();

    let report = phone.sync(&cloud);
    assert!(report.conflict_copies.is_empty());
    assert_eq!(
        phone.names(),
        [
            "2026/party/0a.rohlut",
            "2026/party/a.ARW.rohdit",
            "2026/party/a.ARW.rohsmart"
        ]
    );
    assert_eq!(phone.exposure("2026/party/a.ARW.rohdit"), 0.5);
}

#[test]
fn folders_that_swap_names_keep_their_photos() {
    let (mut phone, cloud) = (Phone::new(), MemoryStorage::default());
    for (folder, contents) in [("one", b"1"), ("two", b"2")] {
        cloud.put(&format!("{folder}/a.ARW.rohsmart"), contents);
        cloud.put(
            &format!("{folder}/a.ARW.rohdit"),
            &rated(10, contents[0] - b'0'),
        );
    }
    phone.sync(&cloud);
    let (one, two) = (cloud.folder("one").unwrap(), cloud.folder("two").unwrap());
    cloud.move_folder(&one, "waiting");
    cloud.move_folder(&two, "one");
    cloud.move_folder(&one, "two");

    phone.sync(&cloud);
    for name in cloud.names() {
        assert_eq!(phone.read(&name), cloud.contents(&name), "{name}");
    }
    assert_eq!(phone.names(), cloud.names());
}

#[test]
fn a_state_from_before_subfolders_keeps_its_sidecars_and_finds_what_they_hold() {
    let (mut phone, cloud) = Phone::synced(&sidecar(10, 0.0, 1.0));
    // As the app left it, which skipped what was in subfolders.
    let mut state = serde_json::to_value(&phone.state).unwrap();
    let fields = state.as_object_mut().unwrap();
    fields.remove("folders").unwrap();
    fields.remove("lists_folders").unwrap();
    fields.insert("lists_luts".to_owned(), json!(true));
    for sidecar in fields["sidecars"].as_object_mut().unwrap().values_mut() {
        let sidecar = sidecar.as_object_mut().unwrap();
        let path = sidecar.remove("path").unwrap();
        sidecar.insert("name".to_owned(), path);
    }
    phone.state = serde_json::from_value(state).unwrap();
    cloud.move_folder_in("party", &[("a.ARW.rohdit", &rated(10, 3))]);
    phone.edit(|recipe| recipe.light.exposure_ev = 0.5);

    let report = phone.sync(&cloud);
    assert_eq!(report.pulled, ["party/a.ARW.rohdit"]);
    assert_eq!(report.pushed, [SIDECAR]);
    assert!(report.conflict_copies.is_empty());
}
