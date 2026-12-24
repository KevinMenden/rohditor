//! Smart previews and their cache.

use std::sync::Arc;
use std::sync::atomic::Ordering;

use super::*;

const NAMES: [&str; 3] = ["a.ARW.rohsmart", "b.ARW.rohsmart", "c.ARW.rohsmart"];

impl Phone {
    fn fetch(&mut self, cloud: &MemoryStorage, name: &str) -> Result<PathBuf, SyncError> {
        let target = SyncFolder {
            storage: cloud,
            folder: self.folder.path(),
            device: "phone",
            preview_cache_bytes: self.preview_cache_bytes,
        };
        target.fetch_preview(&mut self.state, name)
    }
}

#[test]
fn smart_previews_are_downloaded_updated_and_removed_but_never_uploaded() {
    let (mut phone, cloud) = (Phone::new(), MemoryStorage::default());
    let id = cloud.put(NAMES[0], b"first");
    assert_eq!(phone.sync(&cloud).previews, [NAMES[0]]);
    cloud.put(NAMES[0], b"second");
    phone.write(NAMES[1], b"only here");
    assert_eq!(phone.sync(&cloud).previews, [NAMES[0]]);
    assert_eq!(phone.read(NAMES[0]).unwrap(), b"second");
    assert_eq!(phone.names(), [NAMES[0]]);
    assert_eq!(cloud.names(), [NAMES[0]]);

    cloud.rename(&id, NAMES[2]);
    phone.sync(&cloud);
    assert_eq!(phone.names(), [NAMES[2]]);
    cloud.remove(&id);
    cloud.put(NAMES[2], b"another file");
    phone.sync(&cloud);
    assert_eq!(phone.read(NAMES[2]).unwrap(), b"another file");
}

#[test]
fn a_sync_fills_the_cache_and_opening_a_photo_replaces_the_least_recently_used() {
    let (mut phone, cloud) = (Phone::new(), MemoryStorage::default());
    phone.preview_cache_bytes = 25;
    for name in NAMES {
        cloud.put(name, &[7; 10]);
    }
    phone.sync(&cloud);
    assert_eq!(phone.names(), [NAMES[0], NAMES[1]]);

    // Opening the first one makes the second the least recently used.
    phone.fetch(&cloud, NAMES[0]).unwrap();
    let path = phone.fetch(&cloud, NAMES[2]).unwrap();
    assert_eq!(fs::read(path).unwrap(), [7; 10]);
    assert_eq!(phone.names(), [NAMES[0], NAMES[2]]);
    phone.sync(&cloud);
    assert_eq!(phone.names(), [NAMES[0], NAMES[2]]);

    phone.preview_cache_bytes = 10;
    phone.sync(&cloud);
    assert_eq!(phone.names(), [NAMES[2]]);
}

#[test]
fn an_update_that_outgrows_a_full_cache_replaces_another_smart_preview() {
    let (mut phone, cloud) = (Phone::new(), MemoryStorage::default());
    phone.preview_cache_bytes = 25;
    for name in &NAMES[..2] {
        cloud.put(name, &[7; 10]);
    }
    phone.sync(&cloud);
    cloud.put(NAMES[0], &[8; 16]);
    assert_eq!(phone.sync(&cloud).previews, [NAMES[0]]);
    assert_eq!(phone.read(NAMES[0]).unwrap(), [8; 16]);
    assert_eq!(phone.names(), [NAMES[0]]);
}

#[test]
fn without_a_network_only_downloaded_smart_previews_open() {
    let (mut phone, cloud) = (Phone::new(), MemoryStorage::default());
    phone.preview_cache_bytes = 10;
    for name in &NAMES[..2] {
        cloud.put(name, &[7; 10]);
    }
    phone.sync(&cloud);
    cloud.set_offline(true);
    phone.fetch(&cloud, NAMES[0]).unwrap();
    let failed = phone.fetch(&cloud, NAMES[1]);
    assert!(matches!(failed, Err(SyncError::Storage(_))));
    assert_eq!(
        phone.names(),
        [NAMES[0]],
        "the failed download costs nothing"
    );
    let unknown = phone.fetch(&cloud, NAMES[2]);
    assert!(matches!(unknown, Err(SyncError::UnknownPreview(_))));
}

#[test]
fn a_smart_preview_that_was_deleted_here_is_downloaded_again() {
    let (mut phone, cloud) = (Phone::new(), MemoryStorage::default());
    cloud.put(NAMES[0], b"first");
    phone.sync(&cloud);
    fs::remove_file(phone.path(NAMES[0])).unwrap();
    assert_eq!(phone.sync(&cloud).previews, [NAMES[0]]);
    fs::remove_file(phone.path(NAMES[0])).unwrap();
    phone.fetch(&cloud, NAMES[0]).unwrap();
    assert_eq!(phone.read(NAMES[0]).unwrap(), b"first");
}

#[test]
fn smart_previews_that_a_lost_state_does_not_know_are_removed() {
    let (mut phone, cloud) = (Phone::new(), MemoryStorage::default());
    let gone = cloud.put("a.ARW.rohsmart", &[1; 600]);
    cloud.put("b.ARW.rohsmart", &[2; 300]);
    phone.sync(&cloud);
    phone.state = SyncState::default();
    cloud.remove(&gone);
    cloud.put("c.ARW.rohsmart", &[3; 600]);

    // Until the cloud can be reached, they can still be opened.
    cloud.set_offline(true);
    assert!(phone.try_sync(&cloud).is_err());
    assert_eq!(phone.names(), ["a.ARW.rohsmart", "b.ARW.rohsmart"]);
    cloud.set_offline(false);
    phone.sync(&cloud);
    assert_eq!(phone.names(), ["b.ARW.rohsmart", "c.ARW.rohsmart"]);
}

#[test]
fn a_smart_preview_downloaded_just_before_the_app_was_killed_does_not_stay_for_good() {
    let (mut phone, cloud) = (Phone::new(), MemoryStorage::default());
    cloud.put(NAMES[0], b"first");
    phone.sync(&cloud);
    let saved = phone.state.clone();
    let id = cloud.put(NAMES[1], b"second");
    phone.sync(&cloud);
    // The state of the last sync was not saved.
    phone.state = saved;
    cloud.remove(&id);
    phone.sync(&cloud);
    assert_eq!(phone.names(), [NAMES[0]]);
}

#[test]
fn smart_previews_of_a_lost_state_stay_until_their_update_has_come() {
    let (mut phone, cloud) = (Phone::new(), MemoryStorage::default());
    cloud.put(NAMES[0], &[1; 600]);
    phone.sync(&cloud);
    phone.state = SyncState::default();
    cloud.put(NAMES[0], &[2; 700]);

    // Stopped after the cloud's list, before the second push and the download.
    phone.write(SIDECAR, &rated(10, 1));
    phone.write("b.ARW.rohdit", &rated(10, 2));
    let cancelled = Arc::new(AtomicBool::new(false));
    let cancel = cancelled.clone();
    cloud.before_next_write(move |_| cancel.store(true, Ordering::Relaxed));
    let target = SyncFolder {
        storage: &cloud,
        folder: phone.folder.path(),
        device: "phone",
        preview_cache_bytes: phone.preview_cache_bytes,
    };
    let result = target.sync(
        &mut phone.state,
        &mut SyncReport::default(),
        &|_| (),
        &cancelled,
    );
    assert!(matches!(result, Err(SyncError::Cancelled)));
    cloud.set_offline(true);
    let path = phone.fetch(&cloud, NAMES[0]).unwrap();
    assert_eq!(fs::read(path).unwrap(), [1; 600]);

    cloud.set_offline(false);
    assert_eq!(phone.sync(&cloud).previews, [NAMES[0]]);
    assert_eq!(phone.read(NAMES[0]).unwrap(), [2; 700]);
}

#[test]
fn a_download_that_was_stopped_halfway_leaves_nothing_behind() {
    let (mut phone, cloud) = (Phone::new(), MemoryStorage::default());
    let (partial, sidecar) = (".b.ARW.rohsmart.12.0.tmp", ".b.ARW.rohdit.12.1.tmp");
    phone.write(partial, b"half a smart preview");
    phone.write(sidecar, b"being written by the app");
    phone.sync(&cloud);
    assert_eq!(phone.read(partial), None);
    assert!(phone.read(sidecar).is_some());
}
