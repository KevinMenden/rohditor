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
