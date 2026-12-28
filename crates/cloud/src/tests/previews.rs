//! Smart previews and their cache.

use std::cell::Cell;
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
            open_folder: &self.open_folder,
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
fn the_open_folder_comes_first_and_in_place_of_others() {
    let (mut phone, cloud) = (Phone::new(), MemoryStorage::default());
    phone.preview_cache_bytes = 45;
    for path in ["a/1", "a/2", "b/1", "b/2", "b/c/1", "d/1", "e"] {
        cloud.put(&format!("{path}.ARW.rohsmart"), &[7; 10]);
    }
    let mut sync = |open_folder: &str| {
        *phone.open_folder.lock().unwrap() = Some(open_folder.to_owned());
        let came = phone.sync(&cloud).previews;
        let here = phone.names();
        [came, here].map(|names| names.join(" ").replace(".ARW.rohsmart", ""))
    };
    let [came, here] = sync("b");
    assert_eq!(came, "b/1 b/2 b/c/1 a/1");
    assert_eq!(here, "a/1 b/1 b/2 b/c/1");
    // Those of the last folder stay longest.
    let [came, here] = sync("d");
    assert_eq!(came, "d/1");
    assert!(
        here.starts_with("b/1 b/2 ") || here.contains(" b/1 b/2 "),
        "{here}"
    );
    let [came, here] = sync("a");
    assert!(came.ends_with("a/2"), "{came}");
    assert!(
        here.starts_with("a/1 a/2 ") && here.ends_with("d/1"),
        "{here}"
    );
    // The folder itself, without what is below it.
    assert_eq!(sync("")[0], "e");
}

#[test]
fn an_open_folder_that_is_larger_than_the_cache_does_not_replace_itself() {
    let (mut phone, cloud) = (Phone::new(), MemoryStorage::default());
    phone.preview_cache_bytes = 25;
    phone.open_folder = Mutex::new(Some(String::new()));
    for name in NAMES {
        cloud.put(name, &[7; 10]);
    }
    assert_eq!(phone.sync(&cloud).previews, NAMES[..2]);
}

#[test]
fn a_folder_that_is_opened_during_the_downloads_comes_next() {
    let (mut phone, cloud) = (Phone::new(), MemoryStorage::default());
    for number in 10..50 {
        cloud.put(&format!("a/{number}.ARW.rohsmart"), &[7]);
    }
    cloud.put("b/1.ARW.rohsmart", &[7]);
    let target = SyncFolder {
        storage: &cloud,
        folder: phone.folder.path(),
        device: "phone",
        preview_cache_bytes: 100,
        open_folder: &phone.open_folder,
    };
    let (mut report, saves) = (SyncReport::default(), Cell::new(0));
    // The first time is before the downloads, the second in the middle of them.
    let save = |state: &SyncState| {
        assert_eq!(state.previews().count(), 41);
        saves.set(saves.get() + 1);
        if saves.get() == 2 {
            *phone.open_folder.lock().unwrap() = Some("b".to_owned());
        }
    };
    target
        .sync(
            &mut phone.state,
            &mut report,
            &save,
            &AtomicBool::new(false),
        )
        .unwrap();
    assert_eq!(report.previews.len(), 41);
    assert_eq!(report.previews[20], "b/1.ARW.rohsmart");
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
        open_folder: &phone.open_folder,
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
