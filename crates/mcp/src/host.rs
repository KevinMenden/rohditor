//! The **Photo host**: what the MCP tools need from wherever the photos live.
//!
//! The tools are written once against [`PhotoHost`]. The headless host
//! ([`crate::HeadlessHost`]) reads photos and **Sidecars** on disk; a later host
//! inside the desktop app will serve the photos open there.
//!
//! A tool changes a photo only through [`PhotoHost::change_recipe`]: it hands the host a pure
//! function from the current edits to the next **Recipe**, and the host validates and keeps
//! the result (a sidecar save for the headless host, an undo step for a live one).
//!
//! The host also keeps the user's **Presets**: it lists them with those of the enabled
//! **Preset packs**, and saves new ones where the editor finds them.
//!
//! It finds **AI masks** with [`PhotoHost::find_ai_mask`], which a tool then adds to the recipe
//! as a new **Mask layer** through [`PhotoHost::change_recipe`].
//!
//! Finally it exports photos, starting from the user's export presets or last settings
//! ([`PhotoHost::export_choices`]): [`PhotoHost::check_export`] resolves an [`ExportRequest`]
//! without writing anything, so the tool can ask the user to confirm it, and
//! [`PhotoHost::export`] writes the files.

use std::path::{Path, PathBuf};

use rohditor_core::{CancellationToken, ExportSettings};
use rohditor_edit::{AiMaskKind, EditRecipe, RasterMask, WhiteBalance};
use rohditor_engine::batch_export::{BatchNaming, BatchSummary};
use rohditor_engine::export_choices::ExportChoices;
use rohditor_engine::presets::Preset;
use rohditor_engine::style_skills::{NewStyleSkill, StyleSkill, StyleSkills};
use rohditor_image::DisplayRgbImage;
use rohditor_raw::RawFileInfo;
use rohditor_sidecar::PhotoId;
use rohditor_sidecar::marks::PhotoMarks;
use schemars::JsonSchema;
use serde::Serialize;
use thiserror::Error;

use crate::photo_path::photo_path;

/// The prefix of an undo label for a step made by an MCP agent.
pub const AGENT_LABEL_PREFIX: &str = "Agent: ";

/// Whether a history step belongs to an MCP agent rather than the user.
#[must_use]
pub fn is_agent_step(label: Option<&str>) -> bool {
    label.is_some_and(|label| label.starts_with(AGENT_LABEL_PREFIX))
}

/// Photos and serves their metadata, **Recipes** and renders to the tools.
///
/// The `photo` a method takes is the path an agent names it by: that of the RAW file, or for a
/// **Virtual copy** the one [`photo_path`] gives it. A copy is a photo of its own, and never
/// stands in for its original.
///
/// Every method blocks (decoding and rendering take a while), so the server
/// calls them off its async threads.
pub trait PhotoHost: Send + Sync {
    /// The photos and subfolders of `folder`, or of the host's first folder when `None`.
    fn list_photos(&self, folder: Option<&Path>) -> Result<PhotoListing, HostError>;

    /// One photo's capture metadata, **Rating**, **Color label** and saved recipe.
    fn photo(&self, photo: &Path) -> Result<PhotoRecord, HostError>;

    /// The photo rendered as sRGB, at most `max_long_edge` pixels on its long edge. Stops with
    /// [`HostError::Cancelled`] once `cancel` is cancelled, at least before the RAW is decoded.
    fn render(
        &self,
        photo: &Path,
        variant: PreviewVariant,
        max_long_edge: usize,
        cancel: &CancellationToken,
    ) -> Result<RenderedPhoto, HostError>;

    /// `recipe` with Auto tone run on it, measured on a render of the photo with `recipe`,
    /// which need not be its edits. `None` when the photo has nothing to measure. Changes
    /// nothing: set it with [`Self::change_recipe`]. Cancelled like [`Self::render`].
    fn auto_tone(
        &self,
        photo: &Path,
        recipe: &EditRecipe,
        cancel: &CancellationToken,
    ) -> Result<Option<EditRecipe>, HostError>;

    /// The photo's recipe and the default recipe it is edited against. Working out the defaults
    /// may develop the photo; that stops with [`HostError::Cancelled`] once `cancel` is
    /// cancelled, at least before the RAW is decoded.
    fn edits(&self, photo: &Path, cancel: &CancellationToken) -> Result<PhotoEdits, HostError>;

    /// Replace the photo's recipe with `change(current edits)` as one step, and return the
    /// edits after it. `label` describes the edit for undo history (e.g. `"Agent: set
    /// exposure"`). The host refuses a recipe that does not validate, and a failed step leaves
    /// the photo's recipe as it was. A change that returns the current recipe keeps nothing (a
    /// photo that was never edited stays unedited). Cancelled like [`Self::edits`].
    fn change_recipe(
        &self,
        photo: &Path,
        label: &str,
        change: &mut dyn FnMut(&PhotoEdits) -> EditRecipe,
        cancel: &CancellationToken,
    ) -> Result<ChangedEdits, HostError>;

    /// An AI mask of `kind` on the photo, as the segmentation model finds it on a neutral render
    /// (the editor's **Proxy**) with the photo's current white balance. Changes nothing: add it
    /// to the recipe with [`Self::change_recipe`]. Fails with [`HostError::ModelMissing`] when
    /// the model is not installed. Cancelled like [`Self::render`], and also before the model
    /// runs.
    fn find_ai_mask(
        &self,
        _photo: &Path,
        _kind: AiMaskKind,
        _cancel: &CancellationToken,
    ) -> Result<RasterMask, HostError> {
        Err(HostError::Unsupported("this host makes no AI masks"))
    }

    /// The white balance that makes the photo's scene neutral, as the editor's **Auto** link
    /// works it out from the photo as the editor shows it (its raw settings and camera
    /// profile). `None` when the scene has no neutral to find. Changes nothing: set it with
    /// [`Self::change_recipe`]. Cancelled like [`Self::render`].
    fn auto_white_balance(
        &self,
        _photo: &Path,
        _cancel: &CancellationToken,
    ) -> Result<Option<WhiteBalance>, HostError> {
        Err(HostError::Unsupported(
            "this host makes no automatic white balance",
        ))
    }

    /// The user's presets, then those of the enabled preset packs.
    fn presets(&self) -> Result<PresetListing, HostError>;

    /// Save a new user preset. Refused when a preset of the same name exists: a save never
    /// replaces one.
    fn save_preset(&self, preset: Preset) -> Result<(), HostError>;

    /// The user's **Style skills**, read from disk as they are now, and those of the enabled
    /// preset packs. A host without a configuration directory has none of the user's.
    fn style_skills(&self) -> StyleSkills {
        StyleSkills::default()
    }

    /// Save a new style skill for the user, and return it as it was written. An existing one is
    /// never replaced.
    fn save_style_skill(&self, _skill: &NewStyleSkill) -> Result<StyleSkill, HostError> {
        Err(HostError::Unsupported("this host saves no style skills"))
    }

    /// Whether this host tracks an interactive undo/redo history and exposes the `undo` and
    /// `redo` tools.
    fn supports_history(&self) -> bool {
        false
    }

    /// Undo the latest agent edit on `photo`, or on the active photo when `None`.
    fn undo(&self, _photo: Option<&Path>) -> Result<HistoryOutcome, HostError> {
        Err(HostError::Unsupported("this host has no undo history"))
    }

    /// Redo the latest undone agent edit on `photo`, or on the active photo when `None`.
    fn redo(&self, _photo: Option<&Path>) -> Result<HistoryOutcome, HostError> {
        Err(HostError::Unsupported("this host has no redo history"))
    }

    /// What an export starts from: the user's export preset called `preset`, or without one
    /// the settings of their last export. A host that keeps neither starts from the defaults.
    fn export_choices(&self, preset: Option<&str>) -> Result<ExportChoices, HostError> {
        match preset {
            None => Ok(ExportChoices::default()),
            Some(_) => Err(HostError::Unsupported("this host has no export presets")),
        }
    }

    /// `request` with its photos and folder resolved, once every photo, the folder, the
    /// settings and the file name template have been checked. Writes nothing.
    fn check_export(&self, request: &ExportRequest) -> Result<ExportRequest, HostError>;

    /// Export the photos, each with its saved recipe (or the defaults of a new photo), in
    /// order. A photo that fails is reported and the next one still runs. An existing file is
    /// replaced only when the request's collision policy says so. Stops before the next stage
    /// once `cancel` is cancelled, leaving no partial file.
    fn export(
        &self,
        request: &ExportRequest,
        cancel: &CancellationToken,
    ) -> Result<BatchSummary, HostError>;
}

/// The result of `undo` or `redo` on a live host.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, JsonSchema)]
pub struct HistoryOutcome {
    /// The photo whose history was stepped.
    pub path: String,
    /// Whether an undo or redo step was applied.
    pub changed: bool,
    /// The label of the step that was undone or redone, if it had one.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,
    /// Whether another undo step remains.
    pub can_undo: bool,
    /// Whether another redo step remains.
    pub can_redo: bool,
}

/// Photos to export, and how.
#[derive(Debug, Clone, PartialEq)]
pub struct ExportRequest {
    /// The paths that name the photos in the tools.
    pub photos: Vec<PathBuf>,
    pub settings: ExportSettings,
    /// File names, folder (next to each photo when `None`) and collision policy.
    pub naming: BatchNaming,
}

/// The presets a host knows, with why preset files were skipped.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct PresetListing {
    pub presets: Vec<ListedPreset>,
    /// One line per preset file or pack that could not be read.
    pub warnings: Vec<String>,
}

impl PresetListing {
    /// The preset listed under `id` ([`ListedPreset::id`]).
    #[must_use]
    pub fn find(&self, id: &str) -> Option<&ListedPreset> {
        self.presets.iter().find(|listed| listed.id == id)
    }
}

/// One preset of a [`PresetListing`].
#[derive(Debug, Clone, PartialEq)]
pub struct ListedPreset {
    /// What names it in the tools: a user preset's name, or a pack preset's key
    /// (`plugin:<plugin id>:...`), since two packs may both have a "Warm".
    pub id: String,
    pub preset: Preset,
    /// The plugin whose pack it comes from; such a preset is read-only.
    pub plugin: Option<String>,
}

/// A photo as [`PhotoHost::render`] made it.
#[derive(Debug, Clone)]
pub struct RenderedPhoto {
    pub image: DisplayRgbImage<u8>,
}

/// A photo's recipe, with the defaults that "changed" and a reset are measured against.
#[derive(Debug, Clone, PartialEq)]
pub struct PhotoEdits {
    pub id: PhotoId,
    /// The saved recipe; `None` for a photo that was never edited.
    pub saved: Option<EditRecipe>,
    /// The recipe a newly opened photo starts from: its As Shot white balance and the noise
    /// reduction its noise estimate calls for.
    pub defaults: EditRecipe,
}

impl PhotoEdits {
    /// The path that names the photo in the tools.
    #[must_use]
    pub fn path(&self) -> PathBuf {
        photo_path(&self.id)
    }

    /// The recipe the photo renders with: the saved one, else the defaults.
    #[must_use]
    pub fn recipe(&self) -> &EditRecipe {
        self.saved.as_ref().unwrap_or(&self.defaults)
    }
}

/// The edits after [`PhotoHost::change_recipe`].
#[derive(Debug, Clone, PartialEq)]
pub struct ChangedEdits {
    pub edits: PhotoEdits,
    /// Whether the recipe changed.
    pub changed: bool,
}

/// The contents of one folder.
#[derive(Debug, Clone, PartialEq)]
pub struct PhotoListing {
    pub folder: PathBuf,
    pub folders: Vec<PathBuf>,
    pub photos: Vec<PhotoEntry>,
    /// The photo currently open in the editor, if any.
    pub active: Option<PhotoId>,
    /// The photos currently selected in the editor, if any.
    pub selection: Vec<PhotoId>,
}

/// One photo or virtual copy of a listing.
#[derive(Debug, Clone, PartialEq)]
pub struct PhotoEntry {
    pub id: PhotoId,
    pub marks: PhotoMarks,
    /// Whether the photo has a saved recipe.
    pub edited: bool,
}

/// What a host knows about one photo without rendering it.
#[derive(Debug, Clone)]
pub struct PhotoRecord {
    pub id: PhotoId,
    pub info: RawFileInfo,
    pub marks: PhotoMarks,
    /// The saved recipe; `None` for a photo that was never edited.
    pub recipe: Option<EditRecipe>,
}

/// Which version of a photo to render.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PreviewVariant {
    /// With the saved recipe, or the default recipe when there is none.
    Edited,
    /// With the default recipe a newly opened photo starts from.
    Unedited,
    /// The camera's embedded JPEG.
    Camera,
    /// Like [`Self::Edited`], with mask layer `layer` drawn over it as the editor's red tint, at
    /// full strength.
    Mask { layer: u32 },
}

/// Why a host could not answer.
#[derive(Debug, Error)]
pub enum HostError {
    #[error("{path} is outside the folders this server may read ({roots})")]
    OutsideRoots { path: PathBuf, roots: String },

    #[error("no folder is open in the desktop app")]
    NoFolderOpen,

    #[error("{path} does not exist")]
    NotFound { path: PathBuf },

    #[error("{path} is a folder, not a photo")]
    NotAPhoto { path: PathBuf },

    #[error("{path} has no embedded camera JPEG")]
    NoCameraPreview { path: PathBuf },

    #[error("{path} has no mask layer with the id {layer}; get_edits lists its mask layers")]
    NoMaskLayer { path: PathBuf, layer: u32 },

    #[error(
        "the {kind} mask model is not installed (expected at {path}); the user can download it in Rohditor's Settings, under Models"
    )]
    ModelMissing { kind: &'static str, path: String },

    #[error("could not make the mask: {reason}")]
    Mask { reason: String },

    #[error("the edit of {path} was refused: {reason}")]
    InvalidRecipe { path: PathBuf, reason: String },

    #[error("could not export: {reason}")]
    Export { reason: String },

    #[error("the preset \"{name}\" was not saved: {reason}")]
    PresetNotSaved { name: String, reason: String },

    #[error("the style skill \"{name}\" was not saved: {reason}")]
    StyleNotSaved { name: String, reason: String },

    #[error("{0}")]
    Unsupported(&'static str),

    #[error("the request was cancelled")]
    Cancelled,

    #[error("{context} {path}: {reason}")]
    Failed {
        context: &'static str,
        path: PathBuf,
        reason: String,
    },
}

impl HostError {
    pub(crate) fn style_not_saved(name: &str, reason: impl Into<String>) -> Self {
        Self::StyleNotSaved {
            name: name.to_owned(),
            reason: reason.into(),
        }
    }

    /// A failure of one step on one photo.
    pub(crate) fn failed(
        context: &'static str,
        path: &Path,
        reason: impl std::fmt::Display,
    ) -> Self {
        Self::Failed {
            context,
            path: path.to_owned(),
            reason: reason.to_string(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::is_agent_step;

    #[test]
    fn agent_steps_are_identified_by_their_label_prefix() {
        assert!(!is_agent_step(None));
        assert!(!is_agent_step(Some("Exposure")));
        assert!(!is_agent_step(Some("agent: set exposure")));
        assert!(is_agent_step(Some("Agent: set exposure")));
    }
}
