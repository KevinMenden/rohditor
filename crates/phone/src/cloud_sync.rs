//! One sync of the phone's folder with a folder in the cloud, and what is left to sync.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError, TryLockError};
use std::thread;
use std::time::Duration;

use rohditor_cloud::{
    CloudStorage, SkipReason, Skipped, StateError, StorageError, SyncError, SyncFolder, SyncReport,
    SyncState,
};
use rohditor_smartpreview::smart_preview_path;
use sha2::{Digest, Sha256};

use crate::api::{
    CloudError, CloudSyncSettings, SkippedSidecar, SyncEnd, SyncOutcome, SyncSkipReason, SyncStatus,
};

/// Held from loading the state to saving it. The app and its background work may both want to sync,
/// and the one that saves last would forget what the other did.
static SYNCING: Mutex<()> = Mutex::new(());

/// How often a waiting sync looks whether it may start or was cancelled.
const WAIT: Duration = Duration::from_millis(50);

/// A single sync, which can be cancelled from the moment it exists. The apps make a new one for the
/// next sync.
#[cfg_attr(feature = "uniffi", derive(uniffi::Object))]
pub struct CloudSync {
    storage: Arc<dyn CloudStorage + Send + Sync>,
    settings: CloudSyncSettings,
    /// Holds the photos and, beside their folder, the sync state of this one cloud folder.
    directory: PathBuf,
    cancelled: AtomicBool,
    /// The folder that the user looks at.
    open_folder: Mutex<Option<String>>,
    /// The smart previews that the running sync has found in the cloud.
    previews_in_cloud: Mutex<Option<Vec<String>>>,
}

#[derive(Debug, thiserror::Error)]
pub(crate) enum CloudSyncError {
    #[error(transparent)]
    State(#[from] StateError),
    #[error(transparent)]
    Sync(#[from] SyncError),
}

impl CloudSync {
    pub(crate) fn with_storage(
        storage: Arc<dyn CloudStorage + Send + Sync>,
        settings: CloudSyncSettings,
    ) -> Self {
        // An id may have characters that a file name must not have.
        let id = Sha256::digest(&settings.cloud_folder);
        let name: String = id[..16].iter().map(|byte| format!("{byte:02x}")).collect();
        Self {
            storage,
            directory: Path::new(&settings.root).join(name),
            settings,
            cancelled: AtomicBool::new(false),
            open_folder: Mutex::default(),
            previews_in_cloud: Mutex::default(),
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
            luts: report.luts,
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
        let _syncing = self.wait_for_others()?;
        let mut state = self.load_state()?;
        let folder = self.photo_folder();
        let save = |state: &SyncState| {
            // If this fails, so does the last save below, which says so.
            let _ = state.save(&self.state_file());
            *lock(&self.previews_in_cloud) = Some(previews_of(state));
        };
        let result = (self.sync_folder(&folder)).sync(&mut state, report, &save, &self.cancelled);
        // Also after a failed or cancelled sync, so that the next one only does the rest.
        state.save(&self.state_file())?;
        // Not only after downloads: iOS may have ended an earlier sync before it got here. If this
        // fails, the backup is only larger.
        #[cfg(target_os = "ios")]
        let _ = crate::backup::exclude_smart_previews(&folder);
        Ok(result?)
    }

    /// Get the smart preview of `raw_file` from the cloud if it is not here, and note that it is
    /// used, so that others make room first.
    pub(crate) fn fetch(&self, raw_file: &Path) -> Result<(), CloudSyncError> {
        let Some(path) = smart_preview_path(raw_file) else {
            return Ok(());
        };
        let is_here = path.exists();
        let _syncing = if is_here {
            // Not worth waiting for only to note the use.
            match SYNCING.try_lock() {
                Ok(guard) => guard,
                Err(TryLockError::Poisoned(guard)) => guard.into_inner(),
                Err(TryLockError::WouldBlock) => return Ok(()),
            }
        } else {
            self.wait_for_others()?
        };
        let mut state = self.load_state()?;
        let folder = self.photo_folder();
        // The sync knows files by their paths in the folder, with `/` between the names.
        let name = (path.strip_prefix(&folder).unwrap_or(&path).iter())
            .map(|part| part.to_string_lossy())
            .collect::<Vec<_>>()
            .join("/");
        let result = self.sync_folder(&folder).fetch_preview(&mut state, &name);
        state.save(&self.state_file())?;
        #[cfg(target_os = "ios")]
        if !is_here {
            crate::backup::exclude(&path);
        }
        match result {
            // The state was lost. The next sync finds the file.
            Err(SyncError::UnknownPreview(_)) if is_here => Ok(()),
            result => Ok(result.map(drop)?),
        }
    }

    fn wait_for_others(&self) -> Result<MutexGuard<'static, ()>, SyncError> {
        loop {
            if self.cancelled.load(Ordering::Relaxed) {
                return Err(SyncError::Cancelled);
            }
            match SYNCING.try_lock() {
                Ok(guard) => return Ok(guard),
                Err(TryLockError::Poisoned(guard)) => return Ok(guard.into_inner()),
                Err(TryLockError::WouldBlock) => thread::sleep(WAIT),
            }
        }
    }

    pub(crate) fn request_cancel(&self) {
        self.cancelled.store(true, Ordering::Relaxed);
    }

    pub(crate) fn open(&self, folder: Option<String>) {
        *lock(&self.open_folder) = folder;
    }

    pub(crate) fn known_previews(&self) -> Option<Vec<String>> {
        lock(&self.previews_in_cloud).clone()
    }

    pub(crate) fn read_status(&self) -> Result<SyncStatus, CloudSyncError> {
        let state = self.load_state()?;
        Ok(SyncStatus {
            pending: self.sync_folder(&self.photo_folder()).pending(&state)?,
            last_success: state
                .last_success()
                .and_then(|seconds| i64::try_from(seconds).ok()),
            previews_in_cloud: previews_of(&state),
        })
    }

    pub(crate) fn photo_folder(&self) -> PathBuf {
        self.directory.join("photos")
    }

    fn state_file(&self) -> PathBuf {
        self.directory.join("sync-state.json")
    }

    fn sync_folder<'a>(&'a self, folder: &'a Path) -> SyncFolder<'a> {
        SyncFolder {
            storage: &*self.storage,
            folder,
            device: &self.settings.device,
            preview_cache_bytes: u64::from(self.settings.preview_cache_megabytes) * 1_000_000,
            open_folder: &self.open_folder,
        }
    }

    fn load_state(&self) -> Result<SyncState, StateError> {
        match SyncState::load(&self.state_file()) {
            // The user could not repair it, and starting again loses no edit.
            Err(StateError::Json { .. }) => Ok(SyncState::default()),
            state => state,
        }
    }
}

fn previews_of(state: &SyncState) -> Vec<String> {
    state.previews().map(str::to_owned).collect()
}

/// Nothing panics while it holds one of these, and if it did, the value would still be whole.
fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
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

impl From<CloudSyncError> for CloudError {
    fn from(error: CloudSyncError) -> Self {
        let message = error.to_string();
        match error.end() {
            SyncEnd::SignInRequired => Self::SignInRequired { message },
            _ => Self::Failed { message },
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

    use rohditor_cloud::{ItemId, MemoryStorage};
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
            self.session().photo_folder()
        }

        /// A new sync, as after a restart of the app: only the files are left of the last one.
        fn session(&self) -> CloudSync {
            CloudSync::with_storage(
                self.cloud.clone(),
                CloudSyncSettings {
                    cloud_folder: self.cloud_folder.to_owned(),
                    root: self.directory.path().to_string_lossy().into_owned(),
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

        /// The smart previews on the phone, of those that the tests use.
        fn previews(&self) -> Vec<&'static str> {
            ["2026/a.ARW.rohsmart", "a.ARW.rohsmart", "b.ARW.rohsmart"]
                .into_iter()
                .filter(|path| self.folder().join(path).exists())
                .collect()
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
        phone.cloud.put("0a.rohlut", b"a LUT");
        let before = phone.status();
        assert_eq!((before.pending.len(), before.last_success), (0, None));

        let outcome = phone.sync();
        assert_eq!(outcome.pulled, [SIDECAR]);
        assert!(outcome.pushed.is_empty());
        // The second one does not fit into the megabyte.
        assert_eq!(outcome.smart_previews, ["a.ARW.rohsmart"]);
        assert_eq!(outcome.luts, ["0a.rohlut"]);
        assert_eq!(outcome.skipped.len(), 1);
        assert_eq!(outcome.skipped[0].name, "b.ARW.rohdit");
        assert_eq!(outcome.skipped[0].reason, SyncSkipReason::DamagedInCloud);
        assert_eq!(phone.exposure(), 0.5);
        assert!(phone.status().last_success.is_some());

        let again = phone.sync();
        assert!(again.pulled.is_empty() && again.smart_previews.is_empty());
    }

    #[test]
    fn a_smart_preview_beyond_the_limit_comes_when_its_photo_is_opened() {
        let phone = Phone::new();
        phone.cloud.put("a.ARW.rohsmart", &[1; 600_000]);
        phone.cloud.put("b.ARW.rohsmart", &[2; 600_000]);
        phone.sync();
        assert_eq!(phone.previews(), ["a.ARW.rohsmart"]);

        let (a, b) = (phone.folder().join("a.ARW"), phone.folder().join("b.ARW"));
        phone.cloud.set_offline(true);
        phone.session().fetch(&a).expect("it is here");
        phone.session().fetch(&b).expect_err("offline");
        phone.cloud.set_offline(false);
        phone.session().fetch(&b).expect("fetch");
        assert!(phone.folder().join("b.ARW.rohsmart").exists());
        // It made room, and a sync does not undo that.
        phone.sync();
        assert_eq!(phone.previews(), ["b.ARW.rohsmart"]);
        assert_eq!(
            phone.status().previews_in_cloud.len(),
            2,
            "also the one here"
        );
    }

    #[test]
    fn the_smart_preview_of_a_photo_in_a_subfolder_comes_when_it_is_opened() {
        let phone = Phone::new();
        phone.cloud.put("a.ARW.rohsmart", &[1; 600_000]);
        phone.cloud.put("2026/a.ARW.rohsmart", &[2; 600_000]);
        phone.sync();
        // In the order of their paths, the one in the subfolder came first.
        assert_eq!(phone.previews(), ["2026/a.ARW.rohsmart"]);
        phone
            .session()
            .fetch(&phone.folder().join("a.ARW"))
            .expect("fetch");
        assert_eq!(phone.previews(), ["a.ARW.rohsmart"]);

        let raw = phone.folder().join("2026").join("a.ARW");
        phone.session().fetch(&raw).expect("fetch");
        let preview = fs::read(phone.folder().join("2026/a.ARW.rohsmart"));
        assert_eq!(preview.expect("here"), [2; 600_000]);
    }

    #[test]
    fn the_folder_on_the_screen_is_downloaded_in_place_of_others() {
        let phone = Phone::new();
        phone.cloud.put("2026/a.ARW.rohsmart", &[1; 600_000]);
        phone.cloud.put("a.ARW.rohsmart", &[2; 600_000]);
        phone.sync();
        assert_eq!(phone.previews(), ["2026/a.ARW.rohsmart"]);
        let session = phone.session();
        assert_eq!(session.known_previews(), None);
        session.open(Some(String::new()));
        assert_eq!(session.sync().smart_previews, ["a.ARW.rohsmart"]);
        assert_eq!(phone.previews(), ["a.ARW.rohsmart"]);
    }

    #[test]
    fn a_sync_knows_the_previews_in_the_cloud_before_it_ends() {
        let phone = Phone::new();
        phone.cloud.put("b.ARW.rohsmart", &[1; 600_000]);
        phone.expose(1.0);
        let session = phone.session();
        session.sync();
        assert_eq!(session.known_previews().expect("known"), ["b.ARW.rohsmart"]);
    }

    #[test]
    fn using_the_other_version_of_a_conflict_reaches_the_cloud() {
        let phone = Phone::new();
        phone.cloud.put(SIDECAR, &sidecar(0.0));
        phone.sync();
        phone.expose(1.0);
        phone.cloud.put(SIDECAR, &sidecar(-1.0));
        phone.sync();
        let winner = phone.exposure();

        rohditor_sidecar::use_conflict_copy(&phone.photo(), "Pixel 9").expect("use");
        assert_eq!(phone.exposure(), -winner);
        assert!(
            rohditor_sidecar::delete_conflict_copies(&phone.photo(), 1, |_| true).expect("keep")
        );
        assert!(phone.sync().conflict_copies.is_empty());
        assert_eq!(phone.cloud.names(), [SIDECAR]);
        assert_eq!(
            phone.cloud.contents(SIDECAR),
            fs::read(phone.folder().join(SIDECAR)).ok()
        );
    }

    #[test]
    fn an_edit_made_offline_is_pending_until_a_sync_gets_through() {
        let phone = Phone::new();
        phone.cloud.put(SIDECAR, &sidecar(0.5));
        phone.sync();

        phone.cloud.set_offline(true);
        phone.expose(1.0);
        let outcome = phone.session().sync();
        assert_eq!(outcome.end, SyncEnd::Failed);
        assert!(outcome.error.expect("an error").contains("offline"));
        assert_eq!(phone.status().pending, [SIDECAR]);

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
        assert_eq!(session.sync().end, SyncEnd::Cancelled, "it stays cancelled");

        assert_eq!(phone.sync().pushed, ["b.ARW.rohdit"]);
    }

    #[test]
    fn a_damaged_state_loses_no_edit() {
        let phone = Phone::new();
        phone.expose(1.0);
        phone.sync();
        fs::write(phone.session().state_file(), "half a sta").expect("damage");
        assert!(phone.status().last_success.is_none());
        assert!(phone.sync().conflict_copies.is_empty());
        assert_eq!(phone.exposure(), 1.0);
    }

    #[test]
    fn photos_with_the_same_name_in_two_cloud_folders_do_not_mix() {
        let mut phone = Phone::new();
        phone.expose(1.0);
        phone.sync();
        let first = std::mem::take(&mut phone.cloud);

        // An id as OneDrive has them, with characters that not every file name can have.
        phone.cloud_folder = "ABC!123/*";
        phone.cloud.put(SIDECAR, &sidecar(-1.0));
        let outcome = phone.sync();
        assert!(outcome.pushed.is_empty() && outcome.conflict_copies.is_empty());
        assert_eq!(phone.exposure(), -1.0);

        // Back to the first one, which is still synced.
        (phone.cloud, phone.cloud_folder) = (first, "photos");
        assert_eq!(phone.exposure(), 1.0);
        let again = phone.sync();
        assert!(again.pulled.is_empty() && again.pushed.is_empty());
    }

    #[test]
    fn a_sync_that_waits_for_another_can_be_cancelled() {
        let phone = Phone::new();
        phone.expose(1.0);
        let (first, second) = (phone.session(), Arc::new(phone.session()));
        let waiting = second.clone();
        let (done, ended) = std::sync::mpsc::channel();
        // While the first sync writes, the second one waits until it is cancelled.
        phone.cloud.before_next_write(move |_| {
            let run = thread::spawn(move || waiting.sync().end);
            thread::sleep(2 * WAIT);
            second.request_cancel();
            done.send(run.join().expect("the second sync"))
                .expect("send");
        });
        assert_eq!(first.sync().end, SyncEnd::Finished);
        assert_eq!(ended.recv(), Ok(SyncEnd::Cancelled));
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
        let session = CloudSync::with_storage(Arc::new(signed_out), phone.session().settings);
        let outcome = session.sync();
        assert_eq!(outcome.end, SyncEnd::SignInRequired);
        assert!(outcome.error.is_some());
        assert_eq!(phone.status().pending, [SIDECAR]);
    }
}
