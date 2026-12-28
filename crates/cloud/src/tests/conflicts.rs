//! A photo that was changed on both devices.

use super::*;

#[test]
fn edits_of_different_settings_are_merged() {
    let (mut phone, cloud) = Phone::synced(&sidecar(10, 0.0, 1.0));
    phone.edit(|recipe| recipe.light.exposure_ev = 0.5);
    cloud.put(SIDECAR, &sidecar(20, 0.0, 1.3));
    let report = phone.sync(&cloud);
    assert!(report.conflict_copies.is_empty());
    assert_eq!((report.pushed.len(), report.pulled.len()), (1, 1));
    assert_eq!(phone.look(), (0.5, 1.3));
    assert_eq!(cloud.contents(SIDECAR), phone.read(SIDECAR));
}

#[test]
fn the_later_edit_of_the_same_setting_wins_and_the_other_file_is_kept() {
    for (remote_time, winner, loser) in [(FUTURE, 1.0, 0.5), (20, 0.5, 1.0)] {
        let (mut phone, cloud) = Phone::synced(&sidecar(10, 0.0, 1.0));
        phone.edit(|recipe| recipe.light.exposure_ev = 0.5);
        let local = phone.read(SIDECAR).unwrap();
        let remote = sidecar(remote_time, 1.0, 1.0);
        cloud.put(SIDECAR, &remote);
        let report = phone.sync(&cloud);
        assert_eq!(report.conflict_copies, [CONFLICT_COPY]);
        assert_eq!(phone.look().0, winner);

        let kept = phone.read(CONFLICT_COPY).unwrap();
        assert_eq!(look(&kept).0, loser);
        assert!(kept == local || kept == remote, "the whole file is kept");
        // The other device gets both files.
        assert_eq!(cloud.names(), [CONFLICT_COPY, SIDECAR]);
        assert_eq!(cloud.contents(CONFLICT_COPY), Some(kept));
        assert_eq!(cloud.contents(SIDECAR), phone.read(SIDECAR));
    }
}

#[test]
fn a_second_conflict_does_not_replace_the_first_conflict_copy() {
    let (mut phone, cloud) = Phone::synced(&sidecar(10, 0.0, 1.0));
    for exposure_ev in [1.0, 2.0] {
        phone.edit(|recipe| recipe.light.exposure_ev = exposure_ev);
        cloud.put(SIDECAR, &sidecar(FUTURE, -exposure_ev, 1.0));
        phone.sync(&cloud);
    }
    let kept = [CONFLICT_COPY, "a.ARW.conflict-phone-2.rohdit"]
        .map(|name| look(&cloud.contents(name).unwrap()).0);
    assert_eq!(kept, [1.0, 2.0]);
    assert_eq!(phone.look().0, -2.0);
}

#[test]
fn a_push_that_loses_the_race_merges_and_tries_again() {
    // Another setting, so both edits are in the result.
    let (mut phone, cloud) = Phone::synced(&sidecar(10, 0.0, 1.0));
    phone.edit(|recipe| recipe.light.exposure_ev = 0.5);
    cloud.before_next_write(|cloud| {
        cloud.put(SIDECAR, &sidecar(20, 0.0, 1.3));
    });
    let report = phone.sync(&cloud);
    assert!(report.conflict_copies.is_empty());
    assert_eq!(phone.look(), (0.5, 1.3));
    assert_eq!(cloud.contents(SIDECAR), phone.read(SIDECAR));

    // The same setting, so the losing edit is kept, in the cloud too.
    phone.edit(|recipe| recipe.light.exposure_ev = 0.75);
    cloud.before_next_write(|cloud| {
        cloud.put(SIDECAR, &sidecar(FUTURE, 1.0, 1.3));
    });
    let report = phone.sync(&cloud);
    assert_eq!(report.conflict_copies, [CONFLICT_COPY]);
    assert_eq!(look(&cloud.contents(CONFLICT_COPY).unwrap()).0, 0.75);
    assert_eq!(look(&cloud.contents(SIDECAR).unwrap()).0, 1.0);
}

#[test]
fn two_first_versions_of_a_sidecar_race_too() {
    let (mut phone, cloud) = (Phone::new(), MemoryStorage::default());
    phone.edit(|recipe| recipe.light.exposure_ev = 0.5);
    cloud.before_next_write(|cloud| {
        cloud.put(SIDECAR, &sidecar(FUTURE, 0.0, 1.3));
    });
    let report = phone.sync(&cloud);
    assert_eq!(report.conflict_copies, [CONFLICT_COPY]);
    assert_eq!(phone.look(), (0.0, 1.3));
    assert_eq!(look(&cloud.contents(CONFLICT_COPY).unwrap()), (0.5, 1.0));
}

#[test]
fn a_device_that_never_stops_writing_is_left_for_the_next_sync() {
    fn keep_writing(cloud: &MemoryStorage) {
        cloud.put(SIDECAR, &sidecar(20, 0.0, 1.3));
        cloud.before_next_write(keep_writing);
    }
    let (mut phone, cloud) = Phone::synced(&sidecar(10, 0.0, 1.0));
    phone.edit(|recipe| recipe.light.exposure_ev = 0.5);
    cloud.before_next_write(keep_writing);
    let report = phone.try_sync(&cloud).unwrap();
    let reasons: Vec<_> = report
        .skipped
        .iter()
        .map(|skipped| skipped.reason)
        .collect();
    assert_eq!(reasons, [crate::SkipReason::TooManyChanges]);
    assert_eq!(phone.pending(&cloud), [SIDECAR]);

    cloud.before_next_write(|_| {});
    phone.sync(&cloud);
    assert_eq!(look(&cloud.contents(SIDECAR).unwrap()), (0.5, 1.3));
}

#[test]
fn an_edit_never_goes_over_a_sidecar_of_a_newer_version() {
    let (mut phone, cloud) = Phone::synced(&sidecar(10, 0.0, 1.0));
    phone.edit(|recipe| recipe.light.exposure_ev = 0.5);
    let local = phone.read(SIDECAR);
    let newer = br#"{"format_version":999,"modified":20,"location":"Lisbon"}"#;
    cloud.put(SIDECAR, newer);
    phone.sync(&cloud);
    assert_eq!(cloud.contents(SIDECAR).unwrap(), newer);
    assert_eq!(phone.read(SIDECAR).unwrap(), newer);
    assert_eq!(cloud.contents(CONFLICT_COPY), local);
}

#[test]
fn conflict_copies_of_two_devices_with_one_name_are_both_kept() {
    let (mut phone, cloud) = Phone::synced(&sidecar(10, 0.0, 1.0));
    phone.edit(|recipe| recipe.light.exposure_ev = 0.5);
    let theirs = sidecar(15, 2.0, 1.0);
    cloud.put(CONFLICT_COPY, &theirs);
    cloud.put(SIDECAR, &sidecar(FUTURE, 1.0, 1.0));
    phone.sync(&cloud);
    let exposures: Vec<_> = (cloud.names().iter())
        .map(|name| look(&cloud.contents(name).unwrap()).0)
        .collect();
    assert_eq!(cloud.names(), phone.names());
    assert_eq!(exposures.len(), 3, "{:?}", cloud.names());
    for exposure_ev in [0.5, 1.0, 2.0] {
        assert!(exposures.contains(&exposure_ev), "{exposures:?}");
    }
}

#[test]
fn the_conflict_file_of_a_sync_app_is_kept_and_removed_like_our_own() {
    const THEIRS: &str = "a.ARW (conflicted copy 2026-12-28 093612).rohdit";
    let (mut phone, cloud) = Phone::synced(&sidecar(10, 0.0, 1.0));
    let theirs = sidecar(20, 2.0, 1.0);
    cloud.put(THEIRS, &theirs);
    phone.sync(&cloud);
    assert_eq!(phone.read(THEIRS), Some(theirs));
    assert_eq!(phone.look().0, 0.0, "nothing is merged");

    // The user kept the version in the sidecar.
    fs::remove_file(phone.path(THEIRS)).unwrap();
    phone.sync(&cloud);
    assert_eq!(cloud.names(), [SIDECAR]);
}
