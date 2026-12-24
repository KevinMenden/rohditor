//! One sync of the phone's folder with a folder in the cloud, and what is left to sync.

use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, PoisonError};

use rohditor_cloud::{
    CloudStorage, ItemId, SkipReason, Skipped, StateError, StorageError, SyncError, SyncFolder,
    SyncReport, SyncState,
};

use crate::api::{
    CloudSyncSettings, SkippedSidecar, SyncEnd, SyncOutcome, SyncSkipReason, SyncStatus,
};

/// Held from loading the state to saving it. The app and its background work may both want to sync,
/// and the one that saves last would forget what the other did.
static SYNCING: Mutex<()> = Mutex::new(());

/// A single sync, which can be cancelled from the moment it exists. Dart holds it as an opaque
/// handle and makes a new one for the next sync.
pub struct CloudSync {
    storage: Arc<dyn CloudStorage + Send + Sync>,
    settings: CloudSyncSettings,
    cancelled: AtomicBool,
}

#[derive(Debug, thiserror::Error)]
pub(crate) enum CloudSyncError {
    #[error(transparent)]
    State(#[from] StateError),
    #[error(transparent)]
    Sync(#[from] SyncError),
}

impl CloudSync {
    pub(crate) fn new(
        storage: Arc<dyn CloudStorage + Send + Sync>,
        settings: CloudSyncSettings,
    ) -> Self {
        Self {
            storage,
            settings,
            cancelled: AtomicBool::new(false),
        }
    }

    /// Sync, after any other sync has ended.
    pub(crate) fn sync(&self) -> SyncOutcome {
        let mut report = SyncReport::default();
        let result = self.sync_and_save(&mut report);
        SyncOutcome {
            pulled: report.pulled,
            pushed: report.pushed,
            conflict_copies: report.conflict_copies,
            smart_previews: report.previews,
            skipped: report.skipped.into_iter().map(Into::into).collect(),
            end: match &result {
                Ok(()) => SyncEnd::Finished,
                Err(error) => error.end(),
            },
            error: (result.err())
                .filter(|error| error.end() != SyncEnd::Cancelled)
                .map(|error| error.to_string()),
        }
    }

    fn sync_and_save(&self, report: &mut SyncReport) -> Result<(), CloudSyncError> {
        let _syncing = SYNCING.lock().unwrap_or_else(PoisonError::into_inner);
        let mut state = self.load_state()?;
        let result = (self.sync_folder()).sync(&mut state, report, &self.cancelled);
        // Also after a failed or cancelled sync, so that the next one only does the rest.
        state.save(Path::new(&self.settings.state_file))?;
        Ok(result?)
    }

    pub(crate) fn request_cancel(&self) {
        self.cancelled.store(true, Ordering::Relaxed);
    }

    pub(crate) fn read_status(&self) -> Result<SyncStatus, CloudSyncError> {
        let state = self.load_state()?;
        Ok(SyncStatus {
            pending: self.sync_folder().pending(&state)?,
            last_success: state
                .last_success()
                .and_then(|seconds| i64::try_from(seconds).ok()),
        })
    }

    fn sync_folder(&self) -> SyncFolder<'_> {
        SyncFolder {
            storage: &*self.storage,
            folder: Path::new(&self.settings.folder),
            device: &self.settings.device,
            preview_cache_bytes: u64::from(self.settings.preview_cache_megabytes) * 1_000_000,
        }
    }

    fn load_state(&self) -> Result<SyncState, StateError> {
        let cloud_folder = ItemId(self.settings.cloud_folder.clone());
        match SyncState::load(Path::new(&self.settings.state_file), cloud_folder.clone()) {
            // The user could not repair it, and starting again loses no edit.
            Err(StateError::Json { .. }) => Ok(SyncState::new(cloud_folder)),
            state => state,
        }
    }
}

impl CloudSyncError {
    fn end(&self) -> SyncEnd {
        match self {
            Self::Sync(SyncError::Cancelled) => SyncEnd::Cancelled,
            Self::Sync(SyncError::Storage(StorageError::SignInRequired)) => SyncEnd::SignInRequired,
            _ => SyncEnd::Failed,
        }
    }
}

impl From<Skipped> for SkippedSidecar {
    fn from(skipped: Skipped) -> Self {
        Self {
            name: skipped.name,
            reason: match skipped.reason {
                SkipReason::DamagedInCloud => SyncSkipReason::DamagedInCloud,
                SkipReason::DamagedHere => SyncSkipReason::DamagedHere,
                SkipReason::TooManyChanges => SyncSkipReason::TooManyChanges,
            },
        }
    }
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::path::PathBuf;

    use rohditor_cloud::MemoryStorage;
    use rohditor_edit::EditRecipe;
    use rohditor_sidecar::{PhotoId, load_recipe, save_recipe};
    use tempfile::TempDir;

    use super::*;

    const SIDECAR: &str = "a.ARW.rohdit";

    /// A phone and its cloud. The other device is played by [`MemoryStorage`]'s own methods.
    struct Phone {
        directory: TempDir,
        cloud: Arc<MemoryStorage>,
        cloud_folder: &'static str,
    }

    impl Phone {
        fn new() -> Self {
            Self {
                directory: tempfile::tempdir().expect("scratch folder"),
                cloud: Arc::new(MemoryStorage::default()),
                cloud_folder: "photos",
            }
        }

        fn folder(&self) -> PathBuf {
            self.directory.path().join("photos")
        }

        fn state_file(&self) -> PathBuf {
            self.directory.path().join("sync/state.json")
        }

        /// A new sync, as after a restart of the app: only the files are left of the last one.
        fn session(&self) -> CloudSync {
            CloudSync::new(
                self.cloud.clone(),
                CloudSyncSettings {
                    cloud_folder: self.cloud_folder.to_owned(),
                    folder: self.folder().to_string_lossy().into_owned(),
                    state_file: self.state_file().to_string_lossy().into_owned(),
                    device: "Pixel 9".to_owned(),
                    preview_cache_megabytes: 1,
                },
            )
        }

        /// Sync and expect that it comes to its end.
        fn sync(&self) -> SyncOutcome {
            let outcome = self.session().sync();
            assert_eq!((outcome.end, &outcome.error), (SyncEnd::Finished, &None));
            outcome
        }

        fn status(&self) -> SyncStatus {
            self.session().read_status().expect("status")
        }

        fn photo(&self) -> PhotoId {
            PhotoId::original(self.folder().join("a.ARW"))
        }

        fn expose(&self, exposure_ev: f32) {
            save_recipe(&self.photo(), &exposed(exposure_ev)).expect("save");
        }

        fn exposure(&self) -> f32 {
            let recipe = load_recipe(&self.photo()).expect("load").expect("an edit");
            recipe.light.exposure_ev
        }
    }

    fn exposed(exposure_ev: f32) -> EditRecipe {
        let mut recipe = EditRecipe::default();
        recipe.light.exposure_ev = exposure_ev;
        recipe
    }

    /// The bytes of a sidecar that another device wrote just now.
    fn sidecar(exposure_ev: f32) -> Vec<u8> {
        let folder = tempfile::tempdir().expect("scratch folder");
        let id = PhotoId::original(folder.path().join("a.ARW"));
        save_recipe(&id, &exposed(exposure_ev)).expect("save");
        fs::read(folder.path().join(SIDECAR)).expect("read")
    }

    #[test]
    fn a_first_sync_fills_an_empty_phone() {
        let phone = Phone::new();
        phone.cloud.put(SIDECAR, &sidecar(0.5));
        phone.cloud.put("a.ARW.rohsmart", &[1; 600_000]);
        phone.cloud.put("b.ARW.rohsmart", &[2; 600_000]);
        phone.cloud.put("b.ARW.rohdit", b"half a file");
        let before = phone.status();
        assert_eq!((before.pending.len(), before.last_success), (0, None));

        let outcome = phone.sync();
        assert_eq!(outcome.pulled, [SIDECAR]);
        assert!(outcome.pushed.is_empty());
        // The second one does not fit into the megabyte.
        assert_eq!(outcome.smart_previews, ["a.ARW.rohsmart"]);
        assert_eq!(outcome.skipped.len(), 1);
        assert_eq!(outcome.skipped[0].name, "b.ARW.rohdit");
        assert_eq!(outcome.skipped[0].reason, SyncSkipReason::DamagedInCloud);
        assert_eq!(phone.exposure(), 0.5);
        assert!(phone.status().last_success.is_some());

        let again = phone.sync();
        assert!(again.pulled.is_empty() && again.smart_previews.is_empty());
    }

    #[test]
    fn an_edit_made_offline_is_pending_until_a_sync_gets_through() {
        let phone = Phone::new();
        phone.cloud.put(SIDECAR, &sidecar(0.5));
        phone.sync();
        let synced = phone.status().last_success;

        phone.cloud.set_offline(true);
        phone.expose(1.0);
        let outcome = phone.session().sync();
        assert_eq!(outcome.end, SyncEnd::Failed);
        assert!(outcome.error.expect("an error").contains("offline"));
        assert_eq!(phone.status().pending, [SIDECAR]);
        assert_eq!(phone.status().last_success, synced);

        phone.cloud.set_offline(false);
        assert_eq!(phone.sync().pushed, [SIDECAR]);
        assert!(phone.status().pending.is_empty());
        assert_eq!(
            phone.cloud.contents(SIDECAR),
            fs::read(phone.folder().join(SIDECAR)).ok()
        );
    }

    #[test]
    fn a_conflict_keeps_both_edits() {
        let phone = Phone::new();
        phone.cloud.put(SIDECAR, &sidecar(0.0));
        phone.sync();
        phone.expose(1.0);
        phone.cloud.put(SIDECAR, &sidecar(-1.0));

        let outcome = phone.sync();
        let conflict_copy = "a.ARW.conflict-Pixel-9.rohdit";
        assert_eq!(outcome.conflict_copies, [conflict_copy]);
        assert_eq!(phone.cloud.names(), [conflict_copy, SIDECAR]);
        let kept = PhotoId::original(phone.folder().join("a.ARW.conflict-Pixel-9"));
        let kept = load_recipe(&kept).expect("load").expect("an edit");
        let mut exposures = [phone.exposure(), kept.light.exposure_ev];
        exposures.sort_by(f32::total_cmp);
        assert_eq!(exposures, [-1.0, 1.0]);
        assert!(phone.status().pending.is_empty());
    }

    #[test]
    fn a_cancelled_sync_reports_and_remembers_what_it_did() {
        let phone = Phone::new();
        phone.sync();
        let synced = phone.status().last_success;
        phone.expose(1.0);
        fs::copy(
            phone.folder().join(SIDECAR),
            phone.folder().join("b.ARW.rohdit"),
        )
        .expect("a second edit");

        let session = Arc::new(phone.session());
        let running = Arc::downgrade(&session);
        phone.cloud.before_next_write(move |_| {
            running.upgrade().expect("a running sync").request_cancel();
        });
        let outcome = session.sync();
        assert_eq!((outcome.end, outcome.error), (SyncEnd::Cancelled, None));
        assert_eq!(outcome.pushed, [SIDECAR]);
        assert_eq!(phone.status().pending, ["b.ARW.rohdit"]);
        assert_eq!(phone.status().last_success, synced);
        assert_eq!(session.sync().end, SyncEnd::Cancelled, "it stays cancelled");

        assert_eq!(phone.sync().pushed, ["b.ARW.rohdit"]);
    }

    #[test]
    fn a_damaged_state_or_one_of_another_cloud_folder_loses_no_edit() {
        let mut phone = Phone::new();
        phone.expose(1.0);
        phone.sync();
        fs::write(phone.state_file(), "half a sta").expect("damage");
        assert!(phone.status().last_success.is_none());
        assert!(phone.sync().conflict_copies.is_empty());

        phone.cloud = Arc::new(MemoryStorage::default());
        phone.cloud_folder = "other photos";
        assert_eq!(phone.sync().pushed, [SIDECAR]);
        assert_eq!(phone.exposure(), 1.0);
    }

    #[test]
    fn without_a_sign_in_a_sync_says_so_and_loses_nothing() {
        let phone = Phone::new();
        phone.expose(1.0);
        // The provider asks for a token before it sends anything, so this needs no server.
        let signed_out = rohditor_cloud::OneDrive::new(
            ItemId(phone.cloud_folder.to_owned()),
            Box::new(|| Err(StorageError::SignInRequired)),
        );
        let session = CloudSync::new(Arc::new(signed_out), phone.session().settings);
        let outcome = session.sync();
        assert_eq!(outcome.end, SyncEnd::SignInRequired);
        assert!(outcome.error.is_some());
        assert_eq!(phone.status().pending, [SIDECAR]);
    }
}
