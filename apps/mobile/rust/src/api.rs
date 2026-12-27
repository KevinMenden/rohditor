//! Functions exposed to Dart.
//!
//! Those that are not `sync` run on a bridge worker thread, so Dart awaits them without blocking
//! the UI. Errors reach Dart as text to show.

use std::path::Path;
use std::sync::Arc;

use flutter_rust_bridge::DartFnFuture;
use rohditor_cloud::{ItemId, OneDrive};
use rohditor_sidecar::use_conflict_copy;

pub use crate::cloud_sync::CloudSync;
pub use crate::open_photo::OpenPhoto;
use crate::{cloud_folders, dart_call, library, marking, share, thumbnail};

/// The Rohditor version the Rust library was built from.
#[flutter_rust_bridge::frb(sync)]
pub fn version() -> String {
    env!("CARGO_PKG_VERSION").to_owned()
}

/// A photo or virtual copy of a folder.
pub struct Photo {
    /// Where the RAW file is on the desktop's side: beside the smart preview and the sidecar.
    /// The phone does not have the file itself.
    pub raw_file: String,
    /// The number of a virtual copy, `None` for the photo itself.
    pub copy: Option<u32>,
    /// The file name to show, with the copy number.
    pub name: String,
    /// Zero to five stars.
    pub rating: u8,
    pub label: Option<PhotoLabel>,
    pub smart_preview: SmartPreviewStatus,
    /// How many other versions there are, from edits on two devices that could not be merged.
    pub other_versions: u32,
}

/// The color label of a photo.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PhotoLabel {
    Red,
    Yellow,
    Green,
    Blue,
    Purple,
}

/// Whether a photo can be shown.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SmartPreviewStatus {
    /// Developed with the settings of the photo's recipe.
    Current,
    /// Usable, but the recipe's settings from before the smart preview changed since.
    OutOfDate,
    /// Only in the cloud, for lack of space here. [`CloudSync::fetch_smart_preview`] gets it.
    InCloud,
    /// The desktop has written none yet.
    Missing,
    /// In the format of an older version. The desktop has to write it again.
    TooOld,
    /// In the format of a newer version, which this app cannot read.
    TooNew,
    /// Damaged.
    Unreadable,
}

/// A slider of the phone app. They all change settings that apply after the smart preview.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Adjustment {
    Exposure,
    Contrast,
    Highlights,
    Shadows,
    Temperature,
    Tint,
    Saturation,
}

/// Where a slider stands.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct AdjustmentState {
    pub adjustment: Adjustment,
    pub value: f64,
    pub minimum: f64,
    pub maximum: f64,
    /// The value without an effect, from which the shown percentages count.
    pub neutral: f64,
    /// Whether the value is another one than a reset gives.
    pub changed: bool,
}

/// What the edit controls of an open photo show.
#[derive(Debug, Clone, PartialEq)]
pub struct EditState {
    /// In the order to show them.
    pub adjustments: Vec<AdjustmentState>,
    pub can_undo: bool,
    pub can_redo: bool,
}

/// Why a photo can be shown but not edited, rated or labelled.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EditLock {
    /// A newer version wrote its sidecar, which this one would damage.
    NewerVersion,
    /// Its sidecar cannot be read.
    Unreadable,
}

/// A rendered photo, ready to draw.
pub struct RenderedPhoto {
    pub width: u32,
    pub height: u32,
    /// Tightly packed RGBA8 sRGB rows.
    pub rgba: Vec<u8>,
    /// Render time in microseconds.
    pub render_micros: u32,
}

/// A folder in the cloud.
pub struct CloudFolder {
    pub id: String,
    pub name: String,
}

/// What the folder picker shows of a folder.
pub struct CloudFolderContents {
    /// The folder's own id, which the top folder is only known by after it was listed.
    pub id: String,
    /// By name.
    pub subfolders: Vec<CloudFolder>,
}

/// Why the cloud did not answer.
#[derive(Debug)]
pub struct CloudError {
    /// The cloud does not accept the sign-in. Otherwise trying again may help.
    pub sign_in_required: bool,
    /// Text to show.
    pub message: String,
}

/// What to sync with what.
pub struct CloudSyncSettings {
    /// The id of the folder in the cloud.
    pub cloud_folder: String,
    /// Where the app keeps what it syncs. Each cloud folder gets a folder of its own in it
    /// ([`CloudSync::folder`]), so that photos with the same name never mix. It need not exist yet.
    pub root: String,
    /// The phone's name, for the names of conflict copies.
    pub device: String,
    /// How much space downloaded smart previews may take.
    pub preview_cache_megabytes: u32,
}

/// What a sync did, by file name. It may have done something also when it was cancelled or failed;
/// the next sync does the rest.
pub struct SyncOutcome {
    /// Sidecars that were changed on the phone.
    pub pulled: Vec<String>,
    /// Sidecars that were changed in the cloud.
    pub pushed: Vec<String>,
    /// New files with the losing version of an edit that two devices changed.
    pub conflict_copies: Vec<String>,
    /// Smart previews that were downloaded.
    pub smart_previews: Vec<String>,
    /// LUTs that were downloaded.
    pub luts: Vec<String>,
    pub skipped: Vec<SkippedSidecar>,
    pub end: SyncEnd,
    /// Text to show if the sync failed or the user has to sign in.
    pub error: Option<String>,
}

/// How a sync ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SyncEnd {
    Finished,
    Cancelled,
    /// The cloud does not accept the sign-in.
    SignInRequired,
    /// Trying again may help, for example when the phone was offline.
    Failed,
}

/// A sidecar that a sync left as it was on both sides.
pub struct SkippedSidecar {
    pub name: String,
    pub reason: SyncSkipReason,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SyncSkipReason {
    /// The file in the cloud cannot be read, perhaps because it is still being uploaded.
    DamagedInCloud,
    /// The file on the phone cannot be read.
    DamagedHere,
    /// Other devices kept changing it. The next sync tries again.
    TooManyChanges,
}

/// What is left to sync.
pub struct SyncStatus {
    /// The names of the sidecars that were changed on the phone since they were last synced.
    pub pending: Vec<String>,
    /// When a sync last came to its end, in seconds since 1970 (UTC).
    pub last_success: Option<i64>,
    /// The names of the smart previews that are only in the cloud, for lack of space here.
    pub previews_in_cloud: Vec<String>,
}

/// The photos and virtual copies of `folder` that have a smart preview or a sidecar, by name.
/// `previews_in_cloud` is that of the [`SyncStatus`].
pub fn list_photos(folder: String, previews_in_cloud: Vec<String>) -> Result<Vec<Photo>, String> {
    library::list(Path::new(&folder), &previews_in_cloud)
        .map_err(|error| format!("Could not read {folder}: {error}"))
}

/// A photo of [`list_photos`] as it is now.
pub fn read_photo(raw_file: String, copy: Option<u32>) -> Photo {
    library::read(&library::photo_id(raw_file, copy))
}

/// Let the photo and its other version trade places, so that doing it again leads back. With
/// several others they take turns. `device` is that of the [`CloudSyncSettings`].
pub fn use_other_version(
    raw_file: String,
    copy: Option<u32>,
    device: String,
) -> Result<(), String> {
    use_conflict_copy(&library::photo_id(raw_file, copy), &device)
        .map(drop)
        .map_err(|error| error.to_string())
}

/// The path of a JPEG of the edited photo, rendered into `cache_folder` unless it is there from
/// before. Its long edge is about `long_edge` pixels.
pub fn thumbnail(
    raw_file: String,
    copy: Option<u32>,
    long_edge: u32,
    cache_folder: String,
) -> Result<String, String> {
    let id = library::photo_id(raw_file, copy);
    thumbnail::cached(&id, long_edge, Path::new(&cache_folder))
        .map(|path| path.to_string_lossy().into_owned())
        .map_err(|error| error.to_string())
}

/// Give a photo zero to five stars.
pub fn set_rating(raw_file: String, copy: Option<u32>, rating: u8) -> Result<(), String> {
    marking::set_rating(&library::photo_id(raw_file, copy), rating)
        .map_err(|error| error.to_string())
}

/// Set the color label of a photo, or take it away.
pub fn set_label(
    raw_file: String,
    copy: Option<u32>,
    label: Option<PhotoLabel>,
) -> Result<(), String> {
    marking::set_label(&library::photo_id(raw_file, copy), label).map_err(|error| error.to_string())
}

/// List a folder of the user's OneDrive, or the top folder without an id.
///
/// `access_token` is asked before every request. It returns null when the user has to sign in, and
/// throws when it cannot get a token for now.
pub fn list_cloud_folder(
    id: Option<String>,
    access_token: impl Fn() -> DartFnFuture<anyhow::Result<Option<String>>> + Send + Sync + 'static,
) -> Result<CloudFolderContents, CloudError> {
    let token = cloud_folders::token_provider(move || dart_call::wait(access_token()));
    cloud_folders::list(id, token)
}

/// Prepare one sync with a folder of the user's OneDrive. Nothing happens until [`CloudSync::run`].
///
/// `access_token` is asked as in [`list_cloud_folder`].
pub fn prepare_cloud_sync(
    settings: CloudSyncSettings,
    access_token: impl Fn() -> DartFnFuture<anyhow::Result<Option<String>>> + Send + Sync + 'static,
) -> CloudSync {
    let token = cloud_folders::token_provider(move || dart_call::wait(access_token()));
    let storage = OneDrive::new(ItemId(settings.cloud_folder.clone()), token);
    CloudSync::new(Arc::new(storage), settings)
}

impl CloudSync {
    /// The folder on the phone with the synced photos, which the first sync creates.
    #[flutter_rust_bridge::frb(sync, getter)]
    pub fn folder(&self) -> String {
        self.photo_folder().to_string_lossy().into_owned()
    }

    /// Sync the sidecars, then the LUTs and the smart previews. If another sync is running, this one waits for
    /// it first.
    pub fn run(&self) -> SyncOutcome {
        self.sync()
    }

    /// Get the smart preview of a photo from the cloud if it is not here, in place of those that
    /// were not used for longest. Call it whenever a photo is opened. It waits for a running sync,
    /// unless the smart preview is here.
    pub fn fetch_smart_preview(&self, raw_file: String) -> Result<(), CloudError> {
        Ok(self.fetch(Path::new(&raw_file))?)
    }

    /// Stop before the next file, also if [`Self::run`] has not started yet. It cannot be started
    /// again: prepare a new one.
    #[flutter_rust_bridge::frb(sync)]
    pub fn cancel(&self) {
        self.request_cancel();
    }

    /// What is left to sync. It needs no connection and no sign-in.
    pub fn status(&self) -> Result<SyncStatus, String> {
        self.read_status().map_err(|error| error.to_string())
    }
}

/// Load a photo or virtual copy into memory to render it. It holds up to 53 MB until Dart
/// disposes it, so open one at a time.
pub fn open_photo(raw_file: String, copy: Option<u32>) -> Result<OpenPhoto, String> {
    OpenPhoto::load(&library::photo_id(raw_file, copy)).map_err(|error| error.to_string())
}

impl OpenPhoto {
    /// Width of the upright, cropped photo at the largest size it can be rendered in.
    #[flutter_rust_bridge::frb(sync, getter)]
    pub fn width(&self) -> u32 {
        self.dimensions().0
    }

    /// Height of the upright, cropped photo at the largest size it can be rendered in.
    #[flutter_rust_bridge::frb(sync, getter)]
    pub fn height(&self) -> u32 {
        self.dimensions().1
    }

    /// Render the photo with its edits, about `long_edge` pixels long or as large as it gets.
    pub fn render(&self, long_edge: u32) -> Result<RenderedPhoto, String> {
        self.render_rgba(long_edge)
            .map_err(|error| error.to_string())
    }

    /// Write the photo with its edits, as large as it gets, to a JPEG file in `folder` and return its
    /// path. It is named after the photo and replaces the one written before.
    pub fn write_jpeg(&self, folder: String) -> Result<String, String> {
        share::write(self, Path::new(&folder))
            .map(|path| path.to_string_lossy().into_owned())
            .map_err(|error| error.to_string())
    }

    /// Why the photo cannot be edited, if it cannot. All changes below then do nothing.
    #[flutter_rust_bridge::frb(sync, getter)]
    pub fn edit_lock(&self) -> Option<EditLock> {
        self.lock_reason()
    }

    /// The name of the LUT of the edit if it is not on the phone. The photo is then shown without it.
    #[flutter_rust_bridge::frb(sync, getter)]
    pub fn missing_lut(&self) -> Option<String> {
        self.missing_lut_name().map(str::to_owned)
    }

    /// Delete the other versions of the photo, of which the user knows `other_versions`. Nothing is
    /// deleted if this version is no longer the one on disk or there are more: open the photo again
    /// to show what there is.
    pub fn keep_this_version(&self, other_versions: u32) -> Result<(), String> {
        self.delete_other_versions(other_versions as usize)
            .map(drop)
            .map_err(|error| error.to_string())
    }

    /// Whether somebody else, such as a sync, changed the edit or the smart preview on disk
    /// or brought the missing LUT, so that the photo should be opened again.
    pub fn is_outdated(&self) -> bool {
        self.differs_from_disk()
    }

    /// What the edit controls show. Ask again after every change.
    #[flutter_rust_bridge::frb(sync, getter)]
    pub fn edit_state(&self) -> EditState {
        self.current_edit_state()
    }

    /// Move a slider to `value` while it is dragged. [`Self::finish_drag`] ends the drag, which
    /// is one undo step.
    #[flutter_rust_bridge::frb(sync)]
    pub fn drag_adjustment(&self, adjustment: Adjustment, value: f64) {
        self.drag(adjustment, value);
    }

    #[flutter_rust_bridge::frb(sync)]
    pub fn finish_drag(&self) {
        self.change(|history, _| history.finish_drag());
    }

    /// Put one slider back to where it is on an unedited photo.
    #[flutter_rust_bridge::frb(sync)]
    pub fn reset_adjustment(&self, adjustment: Adjustment) {
        self.reset(&[adjustment]);
    }

    /// Put all sliders back. Edits that the phone has no controls for stay.
    #[flutter_rust_bridge::frb(sync)]
    pub fn reset_adjustments(&self) {
        self.reset(&Adjustment::ALL);
    }

    #[flutter_rust_bridge::frb(sync)]
    pub fn undo(&self) {
        self.change(|history, _| history.undo());
    }

    #[flutter_rust_bridge::frb(sync)]
    pub fn redo(&self) {
        self.change(|history, _| history.redo());
    }

    /// Write the edit to the photo's sidecar if it changed since it was last written.
    pub fn save(&self) -> Result<(), String> {
        self.write_sidecar().map_err(|error| error.to_string())
    }
}
