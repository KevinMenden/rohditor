//! Functions exposed to Dart. What they do is in `rohditor-phone`; this only translates.
//!
//! Those that are not `sync` run on a bridge worker thread, so Dart awaits them without blocking
//! the UI. Errors reach Dart as text to show.
//!
//! Everything is documented under the same name in [`rohditor_phone::api`]. The types with
//! `#[frb(mirror(...))]` repeat the ones there for the code generator, and the compiler reports it if
//! they differ.

use std::sync::Arc;

use flutter_rust_bridge::{DartFnFuture, frb};
use rohditor_phone::api as phone;
pub use rohditor_phone::api::{
    CloudFolder, CloudFolderContents, CloudSyncSettings, EditLock, FolderContents, Photo,
    RenderedPhoto, SkippedSidecar, SmartPreviewStatus, Subfolder, SyncEnd, SyncOutcome,
    SyncSkipReason, SyncStatus,
};

pub use crate::cloud_sync::CloudSync;
use crate::dart_tokens::DartTokens;
pub use crate::open_photo::OpenPhoto;

#[frb(sync)]
pub fn version() -> String {
    phone::version()
}

// What the generator reads of the types.

#[frb(mirror(Photo))]
pub struct _Photo {
    pub raw_file: String,
    pub copy: Option<u32>,
    pub name: String,
    pub aspect_ratio: Option<f64>,
    pub smart_preview: SmartPreviewStatus,
    pub kept_thumbnail: Option<String>,
    pub other_versions: u32,
}

#[frb(mirror(FolderContents))]
pub struct _FolderContents {
    pub subfolders: Vec<Subfolder>,
    pub photos: Vec<Photo>,
}

#[frb(mirror(Subfolder))]
pub struct _Subfolder {
    pub path: String,
    pub name: String,
    pub photos: u32,
    pub cover: Option<Photo>,
}

#[frb(mirror(SmartPreviewStatus))]
pub enum _SmartPreviewStatus {
    Current,
    OutOfDate,
    InCloud,
    Missing,
    TooOld,
    TooNew,
    Unreadable,
}

/// The adjustments that this app has controls for. Those that only the iPhone app has are not among them,
/// so that a new one there changes nothing here.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Adjustment {
    Exposure,
    Contrast,
    Highlights,
    Shadows,
    Whites,
    Blacks,
    Temperature,
    Tint,
    Saturation,
    Vibrance,
    Texture,
    Clarity,
    Dehaze,
    Vignette,
}

pub struct AdjustmentState {
    pub adjustment: Adjustment,
    pub value: f64,
    pub minimum: f64,
    pub maximum: f64,
    pub neutral: f64,
    pub initial: f64,
    pub changed: bool,
}

pub struct EditState {
    pub adjustments: Vec<AdjustmentState>,
    pub black_and_white: bool,
    pub can_undo: bool,
    pub can_redo: bool,
}

#[frb(mirror(EditLock))]
pub enum _EditLock {
    NewerVersion,
    Unreadable,
}

#[frb(mirror(RenderedPhoto))]
pub struct _RenderedPhoto {
    pub width: u32,
    pub height: u32,
    pub rgba: Vec<u8>,
    pub render_micros: u32,
}

#[frb(mirror(CloudFolder))]
pub struct _CloudFolder {
    pub id: String,
    pub name: String,
}

#[frb(mirror(CloudFolderContents))]
pub struct _CloudFolderContents {
    pub id: String,
    pub subfolders: Vec<CloudFolder>,
}

#[frb(mirror(CloudSyncSettings))]
pub struct _CloudSyncSettings {
    pub cloud_folder: String,
    pub root: String,
    pub device: String,
    pub preview_cache_megabytes: u32,
}

#[frb(mirror(SyncOutcome))]
pub struct _SyncOutcome {
    pub pulled: Vec<String>,
    pub pushed: Vec<String>,
    pub conflict_copies: Vec<String>,
    pub smart_previews: Vec<String>,
    pub luts: Vec<String>,
    pub skipped: Vec<SkippedSidecar>,
    pub end: SyncEnd,
    pub error: Option<String>,
}

#[frb(mirror(SyncEnd))]
pub enum _SyncEnd {
    Finished,
    Cancelled,
    SignInRequired,
    Failed,
}

#[frb(mirror(SkippedSidecar))]
pub struct _SkippedSidecar {
    pub name: String,
    pub reason: SyncSkipReason,
}

#[frb(mirror(SyncSkipReason))]
pub enum _SyncSkipReason {
    DamagedInCloud,
    DamagedHere,
    TooManyChanges,
}

#[frb(mirror(SyncStatus))]
pub struct _SyncStatus {
    pub pending: Vec<String>,
    pub last_success: Option<i64>,
    pub previews_in_cloud: Vec<String>,
}

/// The cloud did not answer. Dart gets it as an exception with these fields.
#[derive(Debug)]
pub struct CloudError {
    pub sign_in_required: bool,
    pub message: String,
}

impl From<phone::CloudError> for CloudError {
    fn from(error: phone::CloudError) -> Self {
        Self {
            sign_in_required: matches!(error, phone::CloudError::SignInRequired { .. }),
            message: error.to_string(),
        }
    }
}

pub fn list_folder(
    main_folder: String,
    path: String,
    previews_in_cloud: Vec<String>,
    thumbnail_folder: String,
) -> Result<FolderContents, String> {
    phone::list_folder(main_folder, path, previews_in_cloud, thumbnail_folder)
        .map_err(|error| error.to_string())
}

pub fn read_photo(raw_file: String, copy: Option<u32>) -> Photo {
    phone::read_photo(raw_file, copy)
}

pub fn use_other_version(
    raw_file: String,
    copy: Option<u32>,
    device: String,
) -> Result<(), String> {
    phone::use_other_version(raw_file, copy, device).map_err(|error| error.to_string())
}

pub fn thumbnail(
    raw_file: String,
    copy: Option<u32>,
    long_edge: u32,
    cache_folder: String,
) -> Result<String, String> {
    phone::thumbnail(raw_file, copy, long_edge, cache_folder).map_err(|error| error.to_string())
}

pub fn list_cloud_folder(
    id: Option<String>,
    access_token: impl Fn() -> DartFnFuture<anyhow::Result<Option<String>>> + Send + Sync + 'static,
) -> Result<CloudFolderContents, CloudError> {
    Ok(phone::list_cloud_folder(
        id,
        Arc::new(DartTokens::new(access_token)),
    )?)
}

/// Prepare one sync, as [`phone::CloudSync::new`]. `access_token` is asked before every request, also
/// by [`list_cloud_folder`]. It returns null when the user has to sign in, and throws when it cannot get
/// a token for now.
pub fn prepare_cloud_sync(
    settings: CloudSyncSettings,
    access_token: impl Fn() -> DartFnFuture<anyhow::Result<Option<String>>> + Send + Sync + 'static,
) -> CloudSync {
    CloudSync(phone::CloudSync::new(
        settings,
        Arc::new(DartTokens::new(access_token)),
    ))
}

impl CloudSync {
    #[frb(sync, getter)]
    pub fn folder(&self) -> String {
        self.0.folder()
    }

    pub fn run(&self) -> SyncOutcome {
        self.0.run()
    }

    pub fn fetch_smart_preview(&self, raw_file: String) -> Result<(), CloudError> {
        Ok(self.0.fetch_smart_preview(raw_file)?)
    }

    #[frb(sync)]
    pub fn cancel(&self) {
        self.0.cancel();
    }

    #[frb(sync, setter)]
    pub fn set_open_folder(&self, path: Option<String>) {
        self.0.set_open_folder(path);
    }

    #[frb(sync, getter)]
    pub fn previews_in_cloud(&self) -> Option<Vec<String>> {
        self.0.previews_in_cloud()
    }

    pub fn status(&self) -> Result<SyncStatus, String> {
        self.0.status().map_err(|error| error.to_string())
    }
}

pub fn open_photo(raw_file: String, copy: Option<u32>) -> Result<OpenPhoto, String> {
    phone::open_photo(raw_file, copy)
        .map(OpenPhoto)
        .map_err(|error| error.to_string())
}

impl OpenPhoto {
    #[frb(sync, getter)]
    pub fn width(&self) -> u32 {
        self.0.width()
    }

    #[frb(sync, getter)]
    pub fn height(&self) -> u32 {
        self.0.height()
    }

    pub fn render(&self, long_edge: u32) -> Result<RenderedPhoto, String> {
        self.0.render(long_edge).map_err(|error| error.to_string())
    }

    pub fn render_before(&self, long_edge: u32) -> Result<RenderedPhoto, String> {
        self.0
            .render_before(long_edge)
            .map_err(|error| error.to_string())
    }

    pub fn write_jpeg(&self, folder: String) -> Result<String, String> {
        self.0.write_jpeg(folder).map_err(|error| error.to_string())
    }

    #[frb(sync, getter)]
    pub fn edit_lock(&self) -> Option<EditLock> {
        self.0.edit_lock()
    }

    #[frb(sync, getter)]
    pub fn missing_lut(&self) -> Option<String> {
        self.0.missing_lut()
    }

    pub fn keep_this_version(&self, other_versions: u32) -> Result<(), String> {
        self.0
            .keep_this_version(other_versions)
            .map_err(|error| error.to_string())
    }

    pub fn is_outdated(&self) -> bool {
        self.0.is_outdated()
    }

    #[frb(sync, getter)]
    pub fn edit_state(&self) -> EditState {
        self.0.edit_state().into()
    }

    #[frb(sync)]
    pub fn drag_adjustment(&self, adjustment: Adjustment, value: f64) {
        self.0.drag_adjustment(adjustment.into(), value);
    }

    #[frb(sync)]
    pub fn finish_drag(&self) {
        self.0.finish_drag();
    }

    #[frb(sync)]
    pub fn reset_adjustment(&self, adjustment: Adjustment) {
        self.0.reset_adjustments(vec![adjustment.into()]);
    }

    #[frb(sync)]
    pub fn reset_adjustments(&self) {
        let all = Adjustment::ALL.map(Into::into);
        self.0.reset_adjustments(all.to_vec());
    }

    #[frb(sync)]
    pub fn undo(&self) {
        self.0.undo();
    }

    #[frb(sync)]
    pub fn redo(&self) {
        self.0.redo();
    }

    pub fn save(&self) -> Result<(), String> {
        self.0.save().map_err(|error| error.to_string())
    }
}
