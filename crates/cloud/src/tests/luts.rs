//! Shared LUTs.

use super::*;

const FILM: &str = "0a.rohlut";
const WARM: &str = "1b.rohlut";

#[test]
fn luts_are_downloaded_updated_and_removed_but_never_uploaded() {
    let (mut phone, cloud) = (Phone::new(), MemoryStorage::default());
    // They come also when no smart preview fits.
    phone.preview_cache_bytes = 0;
    let id = cloud.put(FILM, b"half of it");
    assert_eq!(phone.sync(&cloud).luts, [FILM]);
    cloud.put(FILM, b"all of it");
    phone.write(WARM, b"only here");
    assert_eq!(phone.pending(&cloud), [""; 0]);
    let report = phone.sync(&cloud);
    assert_eq!(report.luts, [FILM]);
    assert!(report.pushed.is_empty());
    assert_eq!(phone.read(FILM).unwrap(), b"all of it");
    assert_eq!(
        (phone.names(), cloud.names()),
        (vec![FILM.into()], vec![FILM.into()])
    );

    fs::remove_file(phone.path(FILM)).unwrap();
    assert_eq!(
        phone.sync(&cloud).luts,
        [FILM],
        "deleted here, so it comes back"
    );

    cloud.rename(&id, WARM);
    assert_eq!(phone.sync(&cloud).luts, [WARM]);
    assert_eq!(phone.names(), [WARM]);
    cloud.remove(&id);
    cloud.put(WARM, b"another file");
    phone.sync(&cloud);
    assert_eq!(phone.read(WARM).unwrap(), b"another file");
}

#[test]
fn luts_that_a_lost_state_does_not_know_are_removed() {
    let (mut phone, cloud) = (Phone::new(), MemoryStorage::default());
    let gone = cloud.put(FILM, b"film");
    cloud.put(WARM, b"warm");
    phone.sync(&cloud);
    phone.state = SyncState::default();
    cloud.remove(&gone);
    phone.sync(&cloud);
    assert_eq!(phone.names(), [WARM]);
}

#[test]
fn a_state_from_before_luts_finds_them_and_keeps_its_sidecars() {
    let (mut phone, cloud) = Phone::synced(&sidecar(10, 0.0, 1.0));
    cloud.put(FILM, b"film");
    phone.sync(&cloud);
    // As an older app left it, which was told of the LUT and skipped it.
    let mut state = serde_json::to_value(&phone.state).unwrap();
    let fields = state.as_object_mut().unwrap();
    fields.remove("luts").unwrap();
    fields.remove("lists_luts").unwrap();
    phone.state = serde_json::from_value(state).unwrap();
    fs::remove_file(phone.path(FILM)).unwrap();

    cloud.put(SIDECAR, &sidecar(20, 1.0, 1.0));
    let report = phone.sync(&cloud);
    assert_eq!(report.luts, [FILM]);
    assert_eq!(report.pulled, [SIDECAR]);
    assert!(report.conflict_copies.is_empty() && report.pushed.is_empty());
    assert_eq!(phone.look(), (1.0, 1.0));
}
