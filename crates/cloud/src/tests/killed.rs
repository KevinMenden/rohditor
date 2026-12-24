//! An app that is stopped in the middle of a sync, so that only what the sync saved is left of the
//! state.

use super::*;

impl Phone {
    /// Sync, but stop the app just before the end.
    fn sync_and_be_killed(&mut self, cloud: &MemoryStorage) {
        self.saved = RefCell::new(self.state.clone());
        self.try_sync(cloud).unwrap();
        self.state = self.saved.take();
    }
}

#[test]
fn an_edit_after_a_push_that_was_not_followed_by_the_end_of_the_sync_is_no_conflict() {
    for first in [sidecar(10, 0.0, 1.0), rated(10, 2)] {
        let (mut phone, cloud) = Phone::synced(&first);
        phone.edit(|recipe| recipe.light.exposure_ev = 0.5);
        phone.sync_and_be_killed(&cloud);
        phone.edit(|recipe| recipe.light.exposure_ev = 1.0);

        let report = phone.sync(&cloud);
        assert_eq!(report.conflict_copies, [""; 0]);
        assert_eq!(cloud.names(), [SIDECAR]);
        assert_eq!(cloud.contents(SIDECAR), phone.read(SIDECAR));
        assert_eq!(phone.look().0, 1.0);
    }
}

#[test]
fn an_edit_after_a_first_push_is_no_conflict_either() {
    let (mut phone, cloud) = (Phone::new(), MemoryStorage::default());
    phone.edit(|recipe| recipe.light.exposure_ev = 0.5);
    phone.sync_and_be_killed(&cloud);
    phone.edit(|recipe| recipe.light.exposure_ev = 1.0);
    assert_eq!(phone.sync(&cloud).conflict_copies, [""; 0]);
}

#[test]
fn an_edit_on_top_of_a_pulled_one_is_no_conflict() {
    // Of a sidecar that was here before, and of a new one.
    for (mut phone, cloud) in [
        Phone::synced(&sidecar(10, 0.0, 1.0)),
        (Phone::new(), MemoryStorage::default()),
    ] {
        cloud.put(SIDECAR, &sidecar(20, 0.5, 1.0));
        phone.sync_and_be_killed(&cloud);
        phone.edit(|recipe| recipe.light.exposure_ev = 1.0);
        assert_eq!(phone.sync(&cloud).conflict_copies, [""; 0]);
        assert_eq!(phone.look().0, 1.0);
    }
}

#[test]
fn a_removal_is_remembered() {
    let (mut phone, cloud) = Phone::synced(&rated(10, 2));
    phone.rate(0);
    phone.sync_and_be_killed(&cloud);
    assert!(phone.state.sidecars.is_empty());
}

#[test]
fn most_downloads_are_not_repeated() {
    let (mut phone, cloud) = (Phone::new(), MemoryStorage::default());
    for number in 0..50 {
        cloud.put(&format!("{number}.ARW.rohsmart"), &[1]);
    }
    phone.sync_and_be_killed(&cloud);
    let reads = cloud.reads();
    phone.sync(&cloud);
    assert_eq!(cloud.reads() - reads, 10);
}
