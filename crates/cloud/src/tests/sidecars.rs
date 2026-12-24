//! Changes that do not conflict, and the order in which things can go wrong.

use rohditor_sidecar::marks::ColorLabel;
use rohditor_sidecar::photo_metadata::PhotoMetadata;
use rohditor_sidecar::{create_copy, delete_copy, load_photo_metadata, update_photo_metadata};

use super::*;
use crate::{SkipReason, Skipped};

fn skipped(reason: SkipReason) -> Vec<Skipped> {
    let name = SIDECAR.to_owned();
    vec![Skipped { name, reason }]
}

#[test]
fn a_local_change_is_pushed() {
    let (mut phone, cloud) = Phone::synced(&sidecar(10, 0.0, 1.0));
    phone.edit(|recipe| recipe.light.exposure_ev = 0.5);
    assert_eq!(phone.pending(&cloud), [SIDECAR]);
    let report = phone.sync(&cloud);
    assert_eq!((report.pushed.len(), report.pulled.len()), (1, 0));
    assert_eq!(cloud.contents(SIDECAR), phone.read(SIDECAR));
    assert_eq!(phone.look(), (0.5, 1.0));
}

#[test]
fn a_remote_change_is_pulled_byte_for_byte() {
    let (mut phone, cloud) = Phone::synced(&sidecar(10, 0.0, 1.0));
    let newer = br#"{"format_version":999,"modified":20,"location":"Lisbon"}"#;
    for contents in [&sidecar(20, 0.5, 1.0)[..], newer] {
        cloud.put(SIDECAR, b"an earlier version in the same list of changes");
        cloud.put(SIDECAR, contents);
        let report = phone.sync(&cloud);
        assert_eq!((report.pushed.len(), report.pulled.len()), (0, 1));
        assert_eq!(phone.read(SIDECAR).unwrap(), contents);
    }
}

#[test]
fn files_that_are_only_on_one_side_go_to_the_other() {
    let (mut phone, cloud) = (Phone::new(), MemoryStorage::default());
    phone.rate(3);
    phone.write("notes.txt", b"mine");
    cloud.put("b.ARW.copy-2.rohdit", &rated(10, 2));
    cloud.put("b.ARW", b"the RAW file");
    cloud.put("../c.ARW.rohdit", &rated(10, 2));
    phone.sync(&cloud);
    assert_eq!(cloud.contents(SIDECAR), phone.read(SIDECAR));
    assert_eq!(phone.names(), [SIDECAR, "b.ARW.copy-2.rohdit", "notes.txt"]);
    assert_eq!(cloud.names().len(), 4);
}

#[test]
fn edits_made_offline_wait_and_are_pushed_later() {
    let (mut phone, cloud) = Phone::synced(&sidecar(10, 0.0, 1.0));
    cloud.set_offline(true);
    phone.edit(|recipe| recipe.light.exposure_ev = 0.5);
    assert!(phone.try_sync(&cloud).is_err());
    phone.rate(4);
    assert!(phone.try_sync(&cloud).is_err());
    assert_eq!(phone.pending(&cloud), [SIDECAR]);

    cloud.set_offline(false);
    cloud.put(SIDECAR, &sidecar(20, 0.0, 1.3));
    let report = phone.sync(&cloud);
    assert!(report.conflict_copies.is_empty());
    assert_eq!((phone.look(), phone.rating()), ((0.5, 1.3), 4));
    assert_eq!(cloud.contents(SIDECAR), phone.read(SIDECAR));
}

#[test]
fn a_rejected_cursor_lists_the_whole_folder_again() {
    let (mut phone, cloud) = Phone::synced(&sidecar(10, 0.0, 1.0));
    let gone = cloud.put("gone.ARW.rohdit", &rated(10, 1));
    phone.sync(&cloud);
    cloud.remove(&gone);
    cloud.put(SIDECAR, &sidecar(20, 0.0, 1.3));
    cloud.reject_cursors();
    phone.edit(|recipe| recipe.light.exposure_ev = 0.5);

    let report = phone.sync(&cloud);
    assert!(
        report.conflict_copies.is_empty(),
        "the bases are still known"
    );
    assert_eq!(phone.look(), (0.5, 1.3));
    assert_eq!(phone.names(), [SIDECAR], "also what was deleted is noticed");
}

#[test]
fn clearing_the_last_mark_deletes_the_sidecar_everywhere() {
    let (mut phone, cloud) = Phone::synced(&rated(10, 3));
    phone.rate(0);
    assert_eq!(phone.names(), [""; 0]);
    assert_eq!(phone.pending(&cloud), [SIDECAR]);
    phone.sync(&cloud);
    assert_eq!(cloud.names(), [""; 0]);

    // Unless the photo was edited elsewhere.
    let (mut phone, cloud) = Phone::synced(&rated(10, 3));
    phone.rate(0);
    let edited = sidecar(20, 0.5, 1.0);
    cloud.before_next_write({
        let edited = edited.clone();
        move |cloud| {
            cloud.put(SIDECAR, &edited);
        }
    });
    phone.sync(&cloud);
    assert_eq!(phone.read(SIDECAR), Some(edited.clone()));
    assert_eq!(cloud.contents(SIDECAR), Some(edited));
}

#[test]
fn an_edit_that_goes_missing_comes_back() {
    let (mut phone, cloud) = Phone::synced(&sidecar(10, 0.5, 1.0));
    fs::remove_file(phone.path(SIDECAR)).unwrap();
    assert!(phone.pending(&cloud).is_empty());
    phone.sync(&cloud);
    assert_eq!(phone.read(SIDECAR), Some(sidecar(10, 0.5, 1.0)));
    assert_eq!(cloud.contents(SIDECAR), phone.read(SIDECAR));
}

#[test]
fn what_the_user_removes_is_removed_everywhere() {
    let (mut phone, cloud) = Phone::synced(&sidecar(10, 0.5, 1.0));
    // A title is library data like a rating.
    update_photo_metadata(&PhotoId::original(phone.path("b.ARW")), |metadata| {
        PhotoMetadata {
            title: "Dawn".to_owned(),
            ..metadata
        }
    })
    .unwrap();
    let copy = create_copy(&phone.photo()).unwrap();
    cloud.put(CONFLICT_COPY, &sidecar(5, 1.0, 1.0));
    phone.sync(&cloud);
    assert_eq!(cloud.names().len(), 4);

    update_photo_metadata(&PhotoId::original(phone.path("b.ARW")), |_| {
        PhotoMetadata::default()
    })
    .unwrap();
    delete_copy(&copy).unwrap();
    fs::remove_file(phone.path(CONFLICT_COPY)).unwrap();
    assert_eq!(phone.pending(&cloud).len(), 3);
    phone.sync(&cloud);
    assert_eq!(cloud.names(), [SIDECAR]);
    assert_eq!(phone.names(), [SIDECAR]);
}

#[test]
fn a_removal_stands_when_only_the_version_in_the_cloud_changes() {
    // Before the list of changes, and just before the delete.
    for races in [false, true] {
        let (mut phone, cloud) = Phone::synced(&rated(10, 3));
        phone.rate(0);
        let save_again = |cloud: &MemoryStorage| {
            cloud.put(SIDECAR, &rated(10, 3));
        };
        if races {
            cloud.before_next_write(save_again);
        } else {
            save_again(&cloud);
        }
        phone.sync(&cloud);
        assert_eq!((cloud.contents(SIDECAR), phone.read(SIDECAR)), (None, None));
    }
}

#[test]
fn clearing_everything_merges_with_a_change_of_something_else() {
    let marked = |marks: Value| {
        json!({"format_version": 1, "modified": 10, "marks": marks, "metadata": {"title": "Dawn"}})
            .to_string()
            .into_bytes()
    };
    let (mut phone, cloud) = Phone::synced(&marked(json!({"rating": 3})));
    phone.rate(0);
    update_photo_metadata(&phone.photo(), |_| PhotoMetadata::default()).unwrap();
    assert_eq!(phone.read(SIDECAR), None);
    cloud.put(SIDECAR, &marked(json!({"rating": 3, "label": "red"})));
    let report = phone.sync(&cloud);
    assert!(report.conflict_copies.is_empty());
    let marks = load_marks(&phone.photo()).unwrap();
    assert_eq!((marks.rating, marks.label), (0, Some(ColorLabel::Red)));
    assert_eq!(load_photo_metadata(&phone.photo()).unwrap().title, "");
    assert_eq!(cloud.contents(SIDECAR), phone.read(SIDECAR));

    // The same with the sides swapped, before the list of changes and just before the push.
    for races in [false, true] {
        let (mut phone, cloud) = Phone::synced(&rated(10, 3));
        update_marks(&phone.photo(), |marks| {
            marks.with(MarksChange::Label(Some(ColorLabel::Red)))
        })
        .unwrap();
        let clear = |cloud: &MemoryStorage| {
            let id = cloud.put(SIDECAR, &rated(10, 3));
            cloud.remove(&id);
        };
        if races {
            cloud.before_next_write(clear);
        } else {
            clear(&cloud);
        }
        phone.sync(&cloud);
        let marks = load_marks(&phone.photo()).unwrap();
        assert_eq!((marks.rating, marks.label), (0, Some(ColorLabel::Red)));
        assert_eq!(cloud.contents(SIDECAR), phone.read(SIDECAR));
    }

    // A text that was cleared here and changed there stays, without an empty conflict copy.
    let titled = |title: &str| {
        json!({"format_version": 1, "metadata": {"title": title}})
            .to_string()
            .into_bytes()
    };
    let (mut phone, cloud) = Phone::synced(&titled("Dawn"));
    update_photo_metadata(&phone.photo(), |_| PhotoMetadata::default()).unwrap();
    cloud.put(SIDECAR, &titled("Dusk"));
    phone.sync(&cloud);
    assert_eq!(phone.names(), [SIDECAR]);
    assert_eq!(load_photo_metadata(&phone.photo()).unwrap().title, "Dusk");
}

#[test]
fn a_folder_that_was_lost_as_a_whole_is_restored_with_its_ratings() {
    let (mut phone, cloud) = Phone::synced(&rated(10, 3));
    // Cleared app storage, or another folder, with the old state.
    for new_file in [None, Some("b.ARW.rohdit")] {
        phone.folder = tempfile::tempdir().unwrap();
        if let Some(name) = new_file {
            phone.write(name, &rated(20, 1));
        }
        assert!(!phone.pending(&cloud).contains(&SIDECAR.to_owned()));
        cloud.set_offline(true);
        assert!(phone.try_sync(&cloud).is_err());
        cloud.set_offline(false);
        phone.sync(&cloud);
        assert_eq!(phone.read(SIDECAR), Some(rated(10, 3)));
        assert_eq!(cloud.contents(SIDECAR), Some(rated(10, 3)));
    }
    // From then on, clearing the rating counts again.
    phone.rate(0);
    phone.sync(&cloud);
    assert_eq!(cloud.contents(SIDECAR), None);
}

#[test]
fn a_remote_deletion_applies_unless_the_photo_was_edited_here() {
    for edited in [false, true] {
        let (mut phone, cloud) = Phone::synced(&sidecar(10, 0.0, 1.0));
        let id = cloud.put(SIDECAR, &sidecar(10, 0.0, 1.0));
        phone.sync(&cloud);
        cloud.remove(&id);
        if edited {
            phone.edit(|recipe| recipe.light.exposure_ev = 0.5);
        }
        phone.sync(&cloud);
        assert_eq!(phone.read(SIDECAR).is_some(), edited);
        assert_eq!(cloud.contents(SIDECAR), phone.read(SIDECAR));
    }
}

#[test]
fn a_file_saved_under_a_new_id_keeps_its_base() {
    let (mut phone, cloud) = Phone::synced(&sidecar(10, 0.0, 1.0));
    let id = cloud.put(SIDECAR, &sidecar(10, 0.0, 1.0));
    phone.sync(&cloud);
    cloud.remove(&id);
    cloud.put(SIDECAR, &sidecar(20, 0.0, 1.3));
    phone.edit(|recipe| recipe.light.exposure_ev = 0.5);
    let report = phone.sync(&cloud);
    assert!(report.conflict_copies.is_empty());
    assert_eq!(phone.look(), (0.5, 1.3));
}

#[test]
fn renamed_files_stay_the_same_files() {
    let (mut phone, cloud) = Phone::synced(&sidecar(10, 0.0, 1.0));
    let first = cloud.put(SIDECAR, &sidecar(10, 0.0, 1.0));
    phone.sync(&cloud);
    phone.edit(|recipe| recipe.light.exposure_ev = 0.5);
    cloud.rename(&first, "z.ARW.rohdit");
    phone.sync(&cloud);
    assert_eq!(phone.names(), ["z.ARW.rohdit"]);
    assert_eq!(cloud.names(), ["z.ARW.rohdit"]);
    assert_eq!(look(&phone.read("z.ARW.rohdit").unwrap()), (0.5, 1.0));

    // Two files swap their names. With marks alone, a file that goes missing would count as
    // removed by the user.
    let (one, two) = ("one.ARW.rohdit", "two.ARW.rohdit");
    let (first, second) = (cloud.put(one, &rated(10, 1)), cloud.put(two, &rated(10, 2)));
    phone.sync(&cloud);
    cloud.rename(&first, "waiting");
    cloud.rename(&second, one);
    cloud.rename(&first, two);
    let report = phone.sync(&cloud);
    assert!(report.conflict_copies.is_empty());
    for (name, contents) in [(one, rated(10, 2)), (two, rated(10, 1))] {
        assert_eq!(phone.read(name), Some(contents.clone()));
        assert_eq!(cloud.contents(name), Some(contents));
    }

    // One gets the name of a deleted one.
    cloud.remove(&second);
    cloud.rename(&first, one);
    phone.sync(&cloud);
    assert_eq!(phone.names(), [one, "z.ARW.rohdit"]);
    assert_eq!(cloud.contents(one), Some(rated(10, 1)));
}

#[test]
fn a_renamed_file_does_not_overwrite_one_that_only_this_device_has() {
    let (mut phone, cloud) = Phone::synced(&sidecar(10, 0.5, 1.0));
    let id = cloud.put(SIDECAR, &sidecar(10, 0.5, 1.0));
    phone.sync(&cloud);
    phone.write("b.ARW.rohdit", &rated(20, 4));
    cloud.rename(&id, "b.ARW.rohdit");
    phone.sync(&cloud);
    let copy = "b.ARW.conflict-phone.rohdit";
    assert_eq!(cloud.names(), [copy, "b.ARW.rohdit"]);
    assert_eq!(cloud.contents(copy), Some(rated(20, 4)));
    assert_eq!(cloud.contents("b.ARW.rohdit"), Some(sidecar(10, 0.5, 1.0)));
}

#[test]
fn damaged_files_are_left_alone_on_both_sides() {
    let contents = sidecar(10, 0.5, 1.0);
    let (mut phone, cloud) = Phone::synced(&contents);
    let damaged = &contents[..40];
    cloud.put(SIDECAR, damaged);
    let report = phone.sync(&cloud);
    assert_eq!(report.skipped, skipped(SkipReason::DamagedInCloud));
    assert_eq!(phone.read(SIDECAR).unwrap(), contents);

    // An edit made here does not replace it either, until the upload there is complete.
    phone.edit(|recipe| recipe.color.saturation = 1.3);
    let report = phone.try_sync(&cloud).unwrap();
    assert_eq!(report.skipped, skipped(SkipReason::DamagedInCloud));
    assert_eq!(cloud.contents(SIDECAR).unwrap(), damaged);
    cloud.put(SIDECAR, &sidecar(20, 0.75, 1.0));
    phone.sync(&cloud);
    assert_eq!(phone.look(), (0.75, 1.3));

    let before = cloud.contents(SIDECAR);
    phone.write(SIDECAR, damaged);
    let report = phone.try_sync(&cloud).unwrap();
    assert_eq!(report.skipped, skipped(SkipReason::DamagedHere));
    assert_eq!(cloud.contents(SIDECAR), before);
}

#[test]
fn a_cancelled_sync_is_finished_by_the_next_one() {
    let (mut phone, cloud) = Phone::synced(&sidecar(10, 0.0, 1.0));
    phone.edit(|recipe| recipe.light.exposure_ev = 0.5);
    cloud.put("b.ARW.rohdit", &rated(10, 2));
    let cancelled = phone.sync_unless(&cloud, true);
    assert!(matches!(cancelled, Err(SyncError::Cancelled)));
    assert_eq!(phone.names(), [SIDECAR]);
    let report = phone.sync(&cloud);
    assert_eq!((report.pushed.len(), report.pulled.len()), (1, 1));
}

#[test]
fn only_a_sync_that_comes_to_its_end_counts_as_a_success() {
    let (mut phone, cloud) = Phone::synced(&sidecar(10, 0.0, 1.0));
    // No clock gives this time.
    phone.state.last_success = Some(1);
    assert!(phone.sync_unless(&cloud, true).is_err());
    cloud.set_offline(true);
    assert!(phone.try_sync(&cloud).is_err());
    assert_eq!(phone.state.last_success(), Some(1));
    cloud.set_offline(false);
    phone.sync(&cloud);
    assert!(phone.state.last_success() > Some(1));
}

#[test]
fn work_that_was_done_but_not_remembered_is_done_again_without_harm() {
    let (mut phone, cloud) = Phone::synced(&sidecar(10, 0.0, 1.0));
    let before = phone.state.clone();
    phone.edit(|recipe| recipe.light.exposure_ev = 0.5);
    cloud.put(SIDECAR, &sidecar(FUTURE, 1.0, 1.3));
    phone.sync(&cloud);
    let (names, contents) = (phone.names(), phone.read(SIDECAR));
    assert_eq!(names, [CONFLICT_COPY, SIDECAR]);
    // The app was stopped before it saved the state.
    phone.state = before;
    phone.sync(&cloud);
    assert_eq!((phone.names(), phone.read(SIDECAR)), (names, contents));
    // The state was lost altogether.
    phone.state = SyncState::default();
    let report = phone.sync(&cloud);
    assert_eq!(report, SyncReport::default());
}
