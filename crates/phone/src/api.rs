//! What the phone apps call.
//!
//! Everything that reads files, renders or uses the network blocks until it is done, so the apps call it on
//! a thread of their own. Functions marked "Quick" may run on the thread of the UI.

use std::path::Path;
use std::sync::Arc;

use async_trait::async_trait;
use rohditor_cloud::{ItemId, OneDrive};
use rohditor_image::Orientation;
use rohditor_sidecar::use_conflict_copy;

pub use crate::cloud_sync::CloudSync;
pub use crate::copied_edit::{CopiedEdit, PastedEdit};
use crate::edit_history::EditHistory;
pub use crate::open_photo::OpenPhoto;
use crate::thumbnail::KeptThumbnails;
use crate::{cloud_folders, folder, library, share, thumbnail};

/// The Rohditor version the Rust library was built from. Quick.
#[cfg_attr(feature = "uniffi", uniffi::export)]
pub fn version() -> String {
    env!("CARGO_PKG_VERSION").to_owned()
}

/// A photo or virtual copy of a folder.
#[cfg_attr(feature = "uniffi", derive(uniffi::Record))]
pub struct Photo {
    /// Where the RAW file is on the desktop's side: beside the smart preview and the sidecar.
    /// The phone does not have the file itself.
    pub raw_file: String,
    /// The number of a virtual copy, `None` for the photo itself.
    pub copy: Option<u32>,
    /// The file name to show, with the copy number.
    pub name: String,
    /// Width by height as the edit crops and turns it. `None` without a usable smart preview here.
    /// That of [`Self::kept_thumbnail`] if there is one.
    pub aspect_ratio: Option<f64>,
    pub smart_preview: SmartPreviewStatus,
    /// The path of the last thumbnail of a photo whose smart preview is only in the cloud, if it was
    /// here before.
    pub kept_thumbnail: Option<String>,
    /// How many other versions there are, from edits on two devices that could not be merged.
    pub other_versions: u32,
}

/// What the library shows of a folder.
#[cfg_attr(feature = "uniffi", derive(uniffi::Record))]
pub struct FolderContents {
    /// Those with photos, by name.
    pub subfolders: Vec<Subfolder>,
    /// The photos and virtual copies directly in the folder, by name.
    pub photos: Vec<Photo>,
}

/// A folder in another one.
#[cfg_attr(feature = "uniffi", derive(uniffi::Record))]
pub struct Subfolder {
    /// Its path in the main folder, with `/` between the names.
    pub path: String,
    pub name: String,
    /// How many photos and virtual copies are in it and in all folders below it.
    pub photos: u32,
    /// The first of them that there is a picture of.
    pub cover: Option<Photo>,
}

/// Whether a photo can be shown.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "uniffi", derive(uniffi::Enum))]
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

/// What the phone app can change. All are settings that apply after the smart preview.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "uniffi", derive(uniffi::Enum))]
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
    /// Only the amount. Its other values stay as the edit has them.
    Vignette,
    /// One setting of one color of the color mixer.
    Mixer {
        color: MixerColor,
        setting: MixerSetting,
    },
}

/// A color of the color mixer. It stands for all colors of the photo near it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "uniffi", derive(uniffi::Enum))]
pub enum MixerColor {
    Red,
    Orange,
    Yellow,
    Green,
    Aqua,
    Blue,
    Purple,
    Magenta,
}

/// What the color mixer changes about a color.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "uniffi", derive(uniffi::Enum))]
pub enum MixerSetting {
    Hue,
    Saturation,
    Luminance,
}

/// The value of an adjustment, and the values it can have.
#[derive(Debug, Clone, Copy, PartialEq)]
#[cfg_attr(feature = "uniffi", derive(uniffi::Record))]
pub struct AdjustmentState {
    pub adjustment: Adjustment,
    pub value: f64,
    pub minimum: f64,
    pub maximum: f64,
    /// The value without an effect, from which the shown percentages count.
    pub neutral: f64,
    /// The value that a reset gives, such as the camera's temperature.
    pub initial: f64,
    /// Whether the value is another one than a reset gives.
    pub changed: bool,
}

/// What the edit controls of an open photo show.
#[derive(Debug, Clone, PartialEq)]
#[cfg_attr(feature = "uniffi", derive(uniffi::Record))]
pub struct EditState {
    /// In the order to show them.
    pub adjustments: Vec<AdjustmentState>,
    /// Whether black and white mode replaces saturation, vibrance and the color mixer.
    pub black_and_white: bool,
    pub can_undo: bool,
    pub can_redo: bool,
}

/// A part of the upright, uncropped photo, whose edges are from 0 to 1.
#[derive(Debug, Clone, Copy, PartialEq)]
#[cfg_attr(feature = "uniffi", derive(uniffi::Record))]
pub struct CropRect {
    pub left: f64,
    pub top: f64,
    pub right: f64,
    pub bottom: f64,
}

/// What the crop controls of an open photo show.
#[derive(Debug, Clone, Copy, PartialEq)]
#[cfg_attr(feature = "uniffi", derive(uniffi::Record))]
pub struct CropState {
    pub rect: CropRect,
    /// Width in pixels of the upright, uncropped photo on the computer.
    pub canvas_width: u32,
    /// Height in pixels of the upright, uncropped photo on the computer.
    pub canvas_height: u32,
    /// How far the photo is turned to straighten it, clockwise, from -45 to 45.
    pub straighten_degrees: f64,
    /// Another number for each way to turn and mirror the photo, to tell them apart.
    pub orientation: u8,
    /// Whether less is shown than fits of the photo as it is turned.
    pub is_cropped: bool,
    /// Whether a reset changes anything.
    pub is_changed: bool,
}

/// Why a photo can be shown but not edited.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "uniffi", derive(uniffi::Enum))]
pub enum EditLock {
    /// A newer version wrote its sidecar, which this one would damage.
    NewerVersion,
    /// Its sidecar cannot be read.
    Unreadable,
}

/// A rendered photo, ready to draw.
#[cfg_attr(feature = "uniffi", derive(uniffi::Record))]
pub struct RenderedPhoto {
    pub width: u32,
    pub height: u32,
    /// Tightly packed RGBA8 sRGB rows.
    pub rgba: Vec<u8>,
    /// Render time in microseconds.
    pub render_micros: u32,
}

/// A folder in the cloud.
#[cfg_attr(feature = "uniffi", derive(uniffi::Record))]
pub struct CloudFolder {
    pub id: String,
    pub name: String,
}

/// What the folder picker shows of a folder.
#[cfg_attr(feature = "uniffi", derive(uniffi::Record))]
pub struct CloudFolderContents {
    /// The folder's own id, which the top folder is only known by after it was listed.
    pub id: String,
    /// By name.
    pub subfolders: Vec<CloudFolder>,
}

/// Why something did not work, as text to show.
#[derive(Debug, thiserror::Error)]
#[cfg_attr(feature = "uniffi", derive(uniffi::Error))]
pub enum PhoneError {
    #[error("{message}")]
    Failed { message: String },
}

impl PhoneError {
    fn new(error: impl ToString) -> Self {
        Self::Failed {
            message: error.to_string(),
        }
    }
}

/// Why the cloud did not answer, with text to show.
#[derive(Debug, thiserror::Error)]
#[cfg_attr(feature = "uniffi", derive(uniffi::Error))]
pub enum CloudError {
    /// The cloud does not accept the sign-in.
    #[error("{message}")]
    SignInRequired { message: String },
    /// Trying again may help.
    #[error("{message}")]
    Failed { message: String },
}

/// Gives out the access tokens for the cloud. The app does this, because it knows the sign-in.
#[cfg_attr(feature = "uniffi", uniffi::export(with_foreign))]
#[async_trait]
pub trait AccessTokens: Send + Sync {
    /// Asked before every request to the cloud. `None` when the user has to sign in.
    ///
    /// The thread that syncs or lists a folder waits for the answer, but not forever.
    async fn access_token(&self) -> Result<Option<String>, AccessTokenError>;
}

/// There is no access token for now, such as without a connection.
#[derive(Debug, thiserror::Error)]
#[cfg_attr(feature = "uniffi", derive(uniffi::Error))]
pub enum AccessTokenError {
    #[error("{message}")]
    Unavailable { message: String },
}

/// Whatever else the app throws. Without this, Rust would panic.
#[cfg(feature = "uniffi")]
impl From<uniffi::UnexpectedUniFFICallbackError> for AccessTokenError {
    fn from(error: uniffi::UnexpectedUniFFICallbackError) -> Self {
        Self::Unavailable {
            message: error.reason,
        }
    }
}

/// What to sync with what.
#[cfg_attr(feature = "uniffi", derive(uniffi::Record))]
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

/// What a sync did, by the paths of the files in the synced folder. It may have done something also
/// when it was cancelled or failed; the next sync does the rest.
#[cfg_attr(feature = "uniffi", derive(uniffi::Record))]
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
#[cfg_attr(feature = "uniffi", derive(uniffi::Enum))]
pub enum SyncEnd {
    Finished,
    Cancelled,
    /// The cloud does not accept the sign-in.
    SignInRequired,
    /// Trying again may help, for example when the phone was offline.
    Failed,
}

/// A sidecar that a sync left as it was on both sides.
#[cfg_attr(feature = "uniffi", derive(uniffi::Record))]
pub struct SkippedSidecar {
    /// Its path in the synced folder.
    pub name: String,
    pub reason: SyncSkipReason,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "uniffi", derive(uniffi::Enum))]
pub enum SyncSkipReason {
    /// The file in the cloud cannot be read, perhaps because it is still being uploaded.
    DamagedInCloud,
    /// The file on the phone cannot be read.
    DamagedHere,
    /// Other devices kept changing it. The next sync tries again.
    TooManyChanges,
}

/// What is left to sync.
#[cfg_attr(feature = "uniffi", derive(uniffi::Record))]
pub struct SyncStatus {
    /// The paths of the sidecars that were changed on the phone since they were last synced.
    pub pending: Vec<String>,
    /// When a sync last came to its end, in seconds since 1970 (UTC).
    pub last_success: Option<i64>,
    /// The paths of the smart previews in the cloud, also of those that are here.
    pub previews_in_cloud: Vec<String>,
}

/// The folder at `path` in `main_folder`, which itself has an empty path. A photo has a smart preview or
/// a sidecar. Rejected ones are left out everywhere.
/// `previews_in_cloud` is that of the [`SyncStatus`] or the [`CloudSync`], and `thumbnail_folder` the
/// cache folder of [`thumbnail`].
#[cfg_attr(feature = "uniffi", uniffi::export)]
pub fn list_folder(
    main_folder: String,
    path: String,
    previews_in_cloud: Vec<String>,
    thumbnail_folder: String,
) -> Result<FolderContents, PhoneError> {
    let main = Path::new(&main_folder);
    let thumbnails = KeptThumbnails::read(Path::new(&thumbnail_folder));
    folder::list(main, &path, &previews_in_cloud, &thumbnails).map_err(|error| PhoneError::Failed {
        message: format!("Could not read {}: {error}", main.join(&path).display()),
    })
}

/// A photo of [`list_folder`] as it is now.
#[cfg_attr(feature = "uniffi", uniffi::export)]
pub fn read_photo(raw_file: String, copy: Option<u32>) -> Photo {
    library::read(&library::photo_id(raw_file, copy))
}

/// Let the photo and its other version trade places, so that doing it again leads back. With
/// several others they take turns. `device` is that of the [`CloudSyncSettings`].
#[cfg_attr(feature = "uniffi", uniffi::export)]
pub fn use_other_version(
    raw_file: String,
    copy: Option<u32>,
    device: String,
) -> Result<(), PhoneError> {
    use_conflict_copy(&library::photo_id(raw_file, copy), &device)
        .map(drop)
        .map_err(PhoneError::new)
}

/// The path of a JPEG of the edited photo, rendered into `cache_folder` unless it is there from
/// before. Its long edge is about `long_edge` pixels.
#[cfg_attr(feature = "uniffi", uniffi::export)]
pub fn thumbnail(
    raw_file: String,
    copy: Option<u32>,
    long_edge: u32,
    cache_folder: String,
) -> Result<String, PhoneError> {
    let id = library::photo_id(raw_file, copy);
    thumbnail::cached(&id, long_edge, Path::new(&cache_folder))
        .map(|path| path.to_string_lossy().into_owned())
        .map_err(PhoneError::new)
}

/// List a folder of the user's OneDrive, or the top folder without an id.
#[cfg_attr(feature = "uniffi", uniffi::export)]
pub fn list_cloud_folder(
    id: Option<String>,
    access_tokens: Arc<dyn AccessTokens>,
) -> Result<CloudFolderContents, CloudError> {
    cloud_folders::list(id, cloud_folders::token_provider(access_tokens))
}

#[cfg_attr(feature = "uniffi", uniffi::export)]
impl CloudSync {
    /// Prepare one sync with a folder of the user's OneDrive. Nothing happens until [`Self::run`].
    #[cfg_attr(feature = "uniffi", uniffi::constructor)]
    pub fn new(settings: CloudSyncSettings, access_tokens: Arc<dyn AccessTokens>) -> Self {
        let token = cloud_folders::token_provider(access_tokens);
        let storage = OneDrive::new(ItemId(settings.cloud_folder.clone()), token);
        Self::with_storage(Arc::new(storage), settings)
    }

    /// The folder on the phone with the synced photos, which the first sync creates. Quick.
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
    /// again: prepare a new one. Quick.
    pub fn cancel(&self) {
        self.request_cancel();
    }

    /// The folder that the user looks at, by its path in [`Self::folder`], or none. Its smart previews are
    /// downloaded before the others and in place of those of other folders. It can change during a sync.
    /// Quick.
    pub fn set_open_folder(&self, path: Option<String>) {
        self.open(path);
    }

    /// The paths of all smart previews in the cloud, once a sync has found new ones. The
    /// [`SyncStatus`] has them too, but only changes at the end of a sync. Quick.
    pub fn previews_in_cloud(&self) -> Option<Vec<String>> {
        self.known_previews()
    }

    /// What is left to sync. It needs no connection and no sign-in.
    pub fn status(&self) -> Result<SyncStatus, PhoneError> {
        self.read_status().map_err(PhoneError::new)
    }
}

/// Load a photo or virtual copy into memory to render it. It holds up to 53 MB, so do not
/// open many at a time.
#[cfg_attr(feature = "uniffi", uniffi::export)]
pub fn open_photo(raw_file: String, copy: Option<u32>) -> Result<Arc<OpenPhoto>, PhoneError> {
    OpenPhoto::load(&library::photo_id(raw_file, copy))
        .map(Arc::new)
        .map_err(PhoneError::new)
}

#[cfg_attr(feature = "uniffi", uniffi::export)]
impl OpenPhoto {
    /// Width of the upright, cropped photo at the largest size it can be rendered in. A change of the
    /// crop changes it, and a turn or straightening can too. Quick.
    pub fn width(&self) -> u32 {
        self.dimensions().0
    }

    /// Height of the upright, cropped photo at the largest size it can be rendered in. A change of the
    /// crop changes it, and a turn or straightening can too. Quick.
    pub fn height(&self) -> u32 {
        self.dimensions().1
    }

    /// Render the photo with its edits, about `long_edge` pixels long or as large as it gets.
    pub fn render(&self, long_edge: u32) -> Result<RenderedPhoto, PhoneError> {
        self.render_rgba(long_edge).map_err(PhoneError::new)
    }

    /// Render the photo without its edits, but cropped and turned like [`Self::render`], in the same
    /// size. Of the changes that can be made here, only the crop and the turns alter it.
    pub fn render_before(&self, long_edge: u32) -> Result<RenderedPhoto, PhoneError> {
        self.render_before_rgba(long_edge).map_err(PhoneError::new)
    }

    /// Render all of the photo to crop it, with its other edits but the vignette, which would follow the
    /// crop. No change of the crop alters it, but straightening, turning and mirroring do.
    pub fn render_uncropped(&self, long_edge: u32) -> Result<RenderedPhoto, PhoneError> {
        self.render_uncropped_rgba(long_edge)
            .map_err(PhoneError::new)
    }

    /// Write the photo with its edits, as large as it gets, to a new JPEG file in `folder` and return
    /// its path. It is named after the photo, with a number if there is such a file already.
    pub fn write_jpeg(&self, folder: String) -> Result<String, PhoneError> {
        share::write(self, Path::new(&folder))
            .map(|path| path.to_string_lossy().into_owned())
            .map_err(PhoneError::new)
    }

    /// Why the photo cannot be edited, if it cannot. All changes below then do nothing. Quick.
    pub fn edit_lock(&self) -> Option<EditLock> {
        self.lock_reason()
    }

    /// The name of the LUT of the edit if it is not on the phone. The photo is then shown without it.
    /// Quick.
    pub fn missing_lut(&self) -> Option<String> {
        self.missing_lut_name()
    }

    /// Delete the other versions of the photo, of which the user knows `other_versions`. Nothing is
    /// deleted if this version is no longer the one on disk or there are more: open the photo again
    /// to show what there is.
    pub fn keep_this_version(&self, other_versions: u32) -> Result<(), PhoneError> {
        self.delete_other_versions(other_versions as usize)
            .map(drop)
            .map_err(PhoneError::new)
    }

    /// Whether somebody else, such as a sync, changed the edit or the smart preview on disk
    /// or brought the missing LUT, so that the photo should be opened again.
    pub fn is_outdated(&self) -> bool {
        self.differs_from_disk()
    }

    /// What the edit controls show. Ask again after every change. Quick.
    pub fn edit_state(&self) -> EditState {
        self.current_edit_state()
    }

    /// Set an adjustment to `value` while the dial is dragged. [`Self::finish_drag`] ends the drag, which
    /// is one undo step. Quick.
    pub fn drag_adjustment(&self, adjustment: Adjustment, value: f64) {
        self.drag(adjustment, value);
    }

    /// Quick.
    pub fn finish_drag(&self) {
        self.change(|history, _| history.finish_drag());
    }

    /// Put these adjustments back to what they are on an unedited photo, as one undo step. Quick.
    pub fn reset_adjustments(&self, adjustments: Vec<Adjustment>) {
        self.reset(&adjustments);
    }

    /// Put all adjustments back. Edits that the phone has no controls for stay. Quick.
    pub fn reset_all_adjustments(&self) {
        self.reset(&Adjustment::all());
    }

    /// Set Exposure, Highlights, Shadows and Blacks to what suits the photo (**Auto tone**), as
    /// one undo step. Returns whether the edit changed: not when there is nothing to
    /// measure, or when it was changed in the meantime.
    pub fn auto_tone(&self) -> Result<bool, PhoneError> {
        self.set_auto_tone().map_err(PhoneError::new)
    }

    /// Turn black and white mode on or off as one undo step. Other color settings stay. Quick.
    pub fn set_black_and_white(&self, enabled: bool) {
        self.change_black_and_white(enabled);
    }

    /// What the crop controls show. Ask again after every change. Quick.
    pub fn crop_state(&self) -> CropState {
        self.current_crop_state()
    }

    /// Crop to `rect` while a finger drags the frame, or as far on the way there as the photo goes. The
    /// frame then slides along the edge of the photo, unless its edges `move_together` to keep the
    /// aspect. [`Self::finish_drag`] ends the drag, which is one undo step. Quick.
    pub fn drag_crop(&self, rect: CropRect, move_together: bool) {
        self.change_crop(EditHistory::drag, |canvas| {
            canvas.dragged(rect, move_together)
        });
    }

    /// Crop to `rect`. If that is not all inside the photo, it is moved there, and shrunk at the same aspect if
    /// it is too large. Quick.
    pub fn set_crop(&self, rect: CropRect) {
        self.change_crop(EditHistory::set, |canvas| canvas.fitted(rect));
    }

    /// Straighten the photo by `degrees`, clockwise, while a dial is dragged. The crop stays inside the
    /// photo: it gets smaller for that, and larger again on the way back. [`Self::finish_drag`] ends the
    /// drag, which is one undo step. Quick.
    pub fn drag_straighten(&self, degrees: f64) {
        self.straighten(degrees);
    }

    /// Turn the photo and its crop by a quarter. Quick.
    pub fn rotate_counterclockwise(&self) {
        self.reorient(Orientation::Rotate270);
    }

    /// Mirror the photo and its crop left to right. Quick.
    pub fn mirror(&self) {
        self.reorient(Orientation::HorizontalFlip);
    }

    /// Show all of the photo again as the camera took it: not cropped, straightened, turned or mirrored.
    /// Quick.
    pub fn reset_crop(&self) {
        self.change_crop(EditHistory::set, |canvas| canvas.reset());
    }

    /// Whether the edit changes how the photo looks, so that there is something to copy. Quick.
    pub fn has_look(&self) -> bool {
        self.has_own_look()
    }

    /// Copy how the photo looks now, also if that is not saved yet. Quick.
    pub fn copy_edit(&self) -> Arc<CopiedEdit> {
        Arc::new(self.copied_edit())
    }

    /// Give the photo the look of `edit`, which is one undo step. Returns the name of its LUT if that is
    /// not in the folder of this photo: it is left out then.
    pub fn paste(&self, edit: &CopiedEdit) -> Option<String> {
        self.paste_edit(edit)
    }

    /// Quick.
    pub fn undo(&self) {
        self.change(|history, _| history.undo());
    }

    /// Quick.
    pub fn redo(&self) {
        self.change(|history, _| history.redo());
    }

    /// Write the edit to the photo's sidecar if it changed since it was last written.
    pub fn save(&self) -> Result<(), PhoneError> {
        self.write_sidecar().map_err(PhoneError::new)
    }
}

/// Give a photo that is not open the look of `edit`, and save that. Its smart preview has to be here.
#[cfg_attr(feature = "uniffi", uniffi::export)]
pub fn paste_edit(
    raw_file: String,
    copy: Option<u32>,
    edit: &CopiedEdit,
) -> Result<Arc<PastedEdit>, PhoneError> {
    PastedEdit::paste(library::photo_id(raw_file, copy), edit)
        .map(Arc::new)
        .map_err(PhoneError::new)
}

#[cfg_attr(feature = "uniffi", uniffi::export)]
impl PastedEdit {
    /// The name of the LUT of the copied edit if it is not in the folder of this photo, which then was
    /// left out. Quick.
    pub fn left_out_lut(&self) -> Option<String> {
        self.left_out_lut_name().map(str::to_owned)
    }

    /// Put back the edit that the photo had before. Returns `false` and changes nothing if the photo was
    /// edited since.
    pub fn undo(&self) -> Result<bool, PhoneError> {
        self.revert().map_err(PhoneError::new)
    }
}
