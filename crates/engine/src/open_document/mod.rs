//! The document a frontend has open, without any UI toolkit.
//!
//! [`OpenDocument`] bundles what the engine tracks per open photo: the edit
//! session, the decoded RAW frame, the preview runtime state, background-job
//! status and the derived data (camera look, noise estimate). The state
//! transitions that worker results cause live here, as methods that return
//! what the frontend must do next (usually "queue a preview"), so a second UI
//! reuses them instead of rewriting the guards. A frontend wraps this type and
//! adds only its own presentation state (textures, overlays, panel models).

mod ai_masks;
mod camera_look;
mod commands;
mod comparison;
mod conflict_copies;
mod disk_change;
mod headroom_overlay;
mod lens;
mod mask_tint;
mod noise;
mod object_selection;
mod paste;
mod picks;
mod presets;
mod retouch;
mod sections;
mod snapshots;
mod worker_events;

use std::path::{Path, PathBuf};
use std::sync::Arc;

use rohditor_core::{
    OutputGeometry, RawCropPolicy, ResolvedCameraColor, StartingWhiteBalance,
    WhiteBalanceCoordinates, resolve_as_shot_camera_color, starting_recipe,
};
use rohditor_edit::{CameraProfileSelection, EditRecipe, Keystone};
use rohditor_image::Orientation;
use rohditor_raw::{RawFileInfo, RawFrame};

pub use ai_masks::{AiMaskFailure, AiMaskStatus, AiMaskTarget};
pub use camera_look::CameraLookState;
pub use commands::CommandAnswer;
pub use comparison::{BeforeBaseline, ComparedDemosaic, ComparisonEvent};
pub use headroom_overlay::HeadroomUpdate;
pub use lens::LensProfiles;
pub use mask_tint::TintUpdate;
pub use noise::{NoisePurpose, NoiseState, NoiseSuggestion};
pub use object_selection::{ObjectClick, ObjectSelectionStatus};
pub use worker_events::DocumentEvent;

use crate::autosave::Autosave;
use crate::coordinator::RenderCoordinator;
use crate::disk_edit::DiskEdit;
use crate::document::{EditSession, PreviewIntent, PreviewTicket};
use crate::plugins::{PluginEditWarning, PluginRegistry};
use crate::preview::{ComparisonPreview, DocumentPreview};

/// An export in flight for the document.
#[derive(Debug)]
pub struct ExportActivity {
    pub id: u64,
    pub recipe_revision: u64,
    pub detail: String,
}

/// A photo (or **Virtual copy**) open for editing.
pub struct OpenDocument {
    pub autosave: Autosave,
    pub id: u64,
    pub path: PathBuf,
    /// Virtual copy number (`None` for the original photo).
    pub copy: Option<u32>,
    pub info: Option<RawFileInfo>,
    pub frame: Option<Arc<RawFrame>>,
    pub edits: EditSession,
    /// The edit in the sidecar as far as this app knows, shared with its saves and the
    /// [`SidecarWatcher`](crate::sidecar_watcher::SidecarWatcher).
    pub disk: DiskEdit,
    /// Preview tickets, resident GPU frame, histogram, view and diagnostics.
    pub preview: DocumentPreview,
    /// The other side of a comparison, while one is shown.
    comparison: Option<ComparisonPreview>,
    /// The photo the comparison shows instead of the before, if any.
    candidate: Option<Box<OpenDocument>>,
    /// The candidate has a zoom of its own, and with it its own Source 1:1.
    candidate_unlinked: bool,
    before_baseline: BeforeBaseline,
    /// The revision the next comparison's requests start at, so that results of
    /// an ended comparison are never taken for the new one's.
    comparison_revision: u64,
    pub open_status: Option<String>,
    pub export_status: Option<ExportActivity>,
    pub lens_profiles: Arc<LensProfiles>,
    pub warning: Option<String>,
    /// See [`Self::edit_warning`].
    edit_warning: Option<String>,
    pub error: Option<String>,
    pub notice: Option<String>,
    /// A newer version wrote the photo's sidecar, so edits are not saved (see
    /// [`Self::mark_read_only`]).
    pub read_only: bool,
    /// The photo has no saved edits, so its default recipe is rebuilt from the
    /// file's own metadata once that arrives.
    pub initialize_white_balance_from_metadata: bool,
    applied_preset: Option<presets::AppliedPreset>,
    /// The photo's snapshots, once [`Self::load_snapshots`] read them.
    snapshots: snapshots::Snapshots,
    camera_look: CameraLookState,
    noise: NoiseState,
    /// A picker's sample on its way from the worker.
    pending_pick: Option<PreviewTicket>,
    /// New retouch spots on their way into the recipe.
    placed_spots: retouch::PlacedSpots,
    mask_tint: mask_tint::MaskTint,
    headroom_overlay: headroom_overlay::HeadroomOverlayState,
    /// The subject or sky mask being made, or why it failed.
    ai_mask: ai_masks::AiMaskState,
    /// The object being selected by clicks, while the frontend selects one.
    object_selection: Option<object_selection::ObjectSelection>,
    /// The plugin command that is running, if any.
    command: commands::CommandState,
}

impl OpenDocument {
    /// A document whose RAW file is still being opened. `warning` says why its saved edit could
    /// not be read.
    pub fn opening(id: u64, path: PathBuf, recipe: EditRecipe, warning: Option<String>) -> Self {
        Self {
            id,
            autosave: Autosave::default(),
            path,
            copy: None,
            info: None,
            frame: None,
            edits: EditSession::from_saved(recipe),
            disk: DiskEdit::default(),
            preview: DocumentPreview::new(id),
            comparison: None,
            candidate: None,
            candidate_unlinked: false,
            before_baseline: BeforeBaseline::default(),
            comparison_revision: 0,
            open_status: Some("Opening RAW file".to_owned()),
            export_status: None,
            lens_profiles: Arc::default(),
            edit_warning: warning,
            warning: None,
            error: None,
            notice: None,
            read_only: false,
            initialize_white_balance_from_metadata: false,
            applied_preset: None,
            snapshots: snapshots::Snapshots::default(),
            camera_look: CameraLookState::default(),
            noise: NoiseState::default(),
            pending_pick: None,
            placed_spots: retouch::PlacedSpots::default(),
            mask_tint: mask_tint::MaskTint::default(),
            headroom_overlay: headroom_overlay::HeadroomOverlayState::default(),
            ai_mask: ai_masks::AiMaskState::default(),
            object_selection: None,
            command: commands::CommandState::default(),
        }
    }

    /// Set the virtual copy number of this document.
    pub fn with_copy(mut self, copy: Option<u32>) -> Self {
        self.copy = copy;
        self
    }

    /// Set what is known of the edit in the sidecar.
    pub fn with_disk_edit(mut self, disk: DiskEdit) -> Self {
        self.disk = disk;
        self
    }

    /// The catalog identity of this open photo or virtual copy.
    pub fn photo_id(&self) -> rohditor_sidecar::PhotoId {
        rohditor_sidecar::PhotoId::from_copy(self.path.clone(), self.copy)
    }

    /// Mark a photo whose sidecar a newer version wrote. It can be looked at and tried things on,
    /// but nothing is saved, and [`Self::edit_warning`] says so.
    pub fn mark_read_only(&mut self) {
        self.read_only = true;
        self.edit_warning = Some(
            "This photo was edited in a newer Rohditor. Changes here are not saved.".to_owned(),
        );
    }

    /// What is wrong with the saved edit, until another one is loaded: it could not be read, or a
    /// newer version wrote it. It is no [`Self::warning`], which every rendered preview replaces.
    pub fn edit_warning(&self) -> Option<&str> {
        self.edit_warning.as_deref()
    }

    /// Fails when a newer version wrote the edit. The document then has only the part of it that
    /// this version understands, which must not end up in an export, a preset or another photo.
    pub fn check_whole_edit(&self) -> Result<(), String> {
        if self.read_only {
            return Err(
                "This photo was edited in a newer Rohditor, so its edit is not used here."
                    .to_owned(),
            );
        }
        Ok(())
    }

    /// Mark a photo that has no saved edits: its default recipe follows the
    /// file's metadata, and `automatic_noise_reduction` lets the estimated noise
    /// reduction join that default.
    pub fn mark_new_photo(&mut self, automatic_noise_reduction: bool) {
        self.initialize_white_balance_from_metadata = true;
        self.noise = NoiseState::for_new_photo(automatic_noise_reduction);
    }

    pub fn file_name(&self) -> String {
        file_name(&self.path)
    }

    pub fn is_dirty(&self) -> bool {
        self.edits.is_dirty()
    }

    /// Whether the shown picture is final for now: the photo is open, the preview and its
    /// histogram match the current edits, no camera look fit or new retouch spot is about to change
    /// them, and a comparison's other side is rendered (or its candidate could not be opened).
    pub fn is_settled(&self) -> bool {
        self.open_status.is_none()
            && self.preview.status.is_none()
            && self.preview.histogram_revision == Some(self.edits.revision())
            && self.spots_being_placed().next().is_none()
            && self.is_headroom_overlay_settled()
            && !self.camera_look_pending()
            && self.is_comparison_settled()
    }

    pub fn ticket(&self) -> PreviewTicket {
        self.preview.ticket(self.edits.revision())
    }

    pub fn accepts_preview(&self, ticket: PreviewTicket, intent: PreviewIntent) -> bool {
        self.preview.accepts(self.edits.revision(), ticket, intent)
    }

    /// The camera color currently selected for the document, resolved with the
    /// core's authoritative As Shot white-balance gains.
    pub fn as_shot_color(&self) -> Option<ResolvedCameraColor> {
        self.as_shot_color_for(&self.edits.recipe().color.camera_profile)
    }

    fn as_shot_color_for(
        &self,
        camera_profile: &CameraProfileSelection,
    ) -> Option<ResolvedCameraColor> {
        let info = self
            .frame
            .as_ref()
            .map(|frame| &frame.info)
            .or(self.info.as_ref())?;
        resolve_as_shot_camera_color(info, camera_profile)
    }

    /// The camera-specific coordinates of the decoder-provided As Shot gains.
    /// Coordinates are a display convenience; rendering keeps using the original
    /// gains when projection is not possible for a particular calibration.
    pub fn as_shot_coordinates(&self) -> Option<WhiteBalanceCoordinates> {
        self.as_shot_coordinates_for(&self.edits.recipe().color.camera_profile)
    }

    fn as_shot_coordinates_for(
        &self,
        camera_profile: &CameraProfileSelection,
    ) -> Option<WhiteBalanceCoordinates> {
        self.as_shot_color_for(camera_profile)
            .and_then(|resolved| resolved.as_shot_coordinates)
    }

    /// The recipe the document is reset to: camera-specific white balance, plus
    /// the noise reduction derived from its own noise estimate when it has one.
    pub fn default_recipe(&self) -> EditRecipe {
        starting_recipe(
            StartingWhiteBalance::Coordinates(self.as_shot_coordinates()),
            self.noise.default_profile(),
        )
    }

    /// What the document warns about its plugin adjustments: plugins that are missing, not
    /// running or of another version. Never fatal; the recipe keeps every entry as it is.
    /// Worked out from the current recipe on every call, so it follows undo, paste and a
    /// plugin being turned on or off.
    pub fn plugin_warnings(&self, plugins: &PluginRegistry) -> Vec<PluginEditWarning> {
        plugins.check_recipe(self.edits.recipe())
    }

    /// LUTs were installed or removed, which the recipe does not show: render again what the
    /// comparison and the headroom overlay show. The caller queues the edit's own preview.
    pub fn luts_changed(&mut self, coordinator: &RenderCoordinator) {
        self.forget_headroom_overlay();
        self.queue_comparison(coordinator);
    }

    /// What the Detail panel shows next to the noise Auto button.
    pub fn noise_suggestion(&self) -> NoiseSuggestion {
        self.noise.suggestion()
    }

    /// Turn or mirror the photo as shown by `change` (e.g. [`Orientation::Rotate90`] for a
    /// quarter turn clockwise), the crop following it, as one undo step. Nothing happens before
    /// the photo's own orientation is known. Returns whether the recipe changed.
    pub fn reorient(&mut self, change: Orientation) -> bool {
        let info = self.frame.as_ref().map(|frame| &frame.info);
        let Some(source) = info.or(self.info.as_ref()).map(|info| info.orientation) else {
            return false;
        };
        let mut next = self.edits.recipe().clone();
        next.geometry = next.geometry.reoriented(source, change);
        self.edits.set_discrete(next)
    }

    /// The geometry of the photo as edited, at its full size: its output dimensions are those of
    /// an export at original size. `None` until the file's metadata is known.
    pub fn output_geometry(&self, policy: RawCropPolicy) -> Option<OutputGeometry> {
        let geometry = &self.edits.recipe().geometry;
        OutputGeometry::of_photo(self.info.as_ref()?, policy, geometry).ok()
    }

    /// Whether the preview of a finished gesture still has to be rendered exactly, because its
    /// last one ran the plugin edits at a reduced size. Ask once the gesture may have ended and
    /// queue a preview then. Cheap enough to run every frame.
    pub const fn exact_preview_due(&self) -> bool {
        self.preview.plugins_reduced() && !self.edits.gesture_active()
    }

    /// Straighten the photo by `degrees`, keeping its keystone correction (see
    /// [`Self::transform`]).
    pub fn straighten(&mut self, degrees: f64, policy: RawCropPolicy, dragging: bool) -> bool {
        let keystone = self.edits.recipe().geometry.keystone;
        self.transform(keystone, degrees, policy, dragging)
    }

    /// Correct the perspective by `keystone` and straighten the photo by `degrees`, the crop
    /// fitted to stay inside it (see `GeometryAdjustments::transformed`). While `dragging`,
    /// every step is part of one gesture and starts from the recipe before it, so that dragging
    /// back grows a chosen crop again; otherwise it is one undo step. Nothing happens before the
    /// photo is decoded, since the fit needs its size. Returns whether the recipe changed.
    pub fn transform(
        &mut self,
        keystone: Keystone,
        degrees: f64,
        policy: RawCropPolicy,
        dragging: bool,
    ) -> bool {
        let Some(frame) = self.frame.as_ref() else {
            return false;
        };
        let current = self.edits.recipe();
        let start = if dragging {
            self.edits.gesture_baseline().unwrap_or(current)
        } else {
            current
        };
        let Ok(photo) = OutputGeometry::of_photo(&frame.info, policy, &start.geometry) else {
            return false;
        };
        let mut next = current.clone();
        next.geometry = start
            .geometry
            .transformed(photo.full_dimensions(), keystone, degrees);
        if dragging {
            self.edits.set_during_gesture(next)
        } else {
            self.edits.set_discrete(next)
        }
    }
}

/// The last path component, for titles and lists.
pub fn file_name(path: &Path) -> String {
    path.file_name()
        .and_then(|name| name.to_str())
        .unwrap_or("RAW file")
        .to_owned()
}

#[cfg(test)]
mod tests {
    use rohditor_core::{PreviewOptions, default_recipe};
    use rohditor_edit::NormalizedCropRect;
    use rohditor_raw::ImageRect;

    use super::*;
    use crate::coordinator::test_support::{
        fake_frame, fixture_plugin_recipe, fixture_plugin_set, sized_frame,
    };
    use crate::preview::{PreviewRequest, PreviewRuntime, ProcessorPreference};

    #[test]
    fn the_output_size_leaves_out_the_sensor_border_and_follows_the_edit() {
        let mut document =
            OpenDocument::opening(1, PathBuf::from("a.cr2"), default_recipe(None), None);
        let size = |document: &OpenDocument| {
            let geometry = document.output_geometry(RawCropPolicy::default())?;
            Some(geometry.output_dimensions())
        };
        assert_eq!(size(&document), None, "the size is not known yet");

        let mut info = sized_frame(72, 50).info;
        info.crop_area = Some(ImageRect {
            x: 8,
            y: 6,
            width: 60,
            height: 40,
        });
        info.orientation = Orientation::Rotate90;
        document.info = Some(info);
        assert_eq!(size(&document), Some((40, 60)));

        let mut recipe = document.edits.recipe().clone();
        recipe.geometry.crop = Some(NormalizedCropRect {
            left: 0.25,
            top: 0.1,
            right: 1.0,
            bottom: 0.6,
        });
        assert!(document.edits.set_discrete(recipe));
        assert_eq!(size(&document), Some((30, 30)));
    }

    #[test]
    fn each_turn_is_one_undo_step_and_waits_for_the_photo() {
        let mut document =
            OpenDocument::opening(1, PathBuf::from("a.arw"), default_recipe(None), None);
        assert!(
            !document.reorient(Orientation::Rotate90),
            "the orientation is not known yet"
        );
        document.frame = Some(Arc::new(fake_frame()));
        let opened = document.edits.recipe().clone();
        for _ in 0..4 {
            assert!(document.reorient(Orientation::Rotate90));
        }
        assert_eq!(document.edits.recipe(), &opened);
        for _ in 0..4 {
            assert!(document.edits.undo());
        }
        assert_eq!(document.edits.recipe(), &opened);
        assert!(!document.edits.can_undo());
    }

    #[test]
    fn a_drag_over_stacked_plugins_leaves_an_exact_preview_due_when_it_ends() {
        let coordinator = RenderCoordinator::new(crate::wake::noop()).expect("worker starts");
        let mut runtime = PreviewRuntime::new(ProcessorPreference::Cpu, None);
        let mut stacked = fixture_plugin_recipe();
        stacked.plugins.push(rohditor_edit::PluginEdit {
            instance_id: "gain-2".to_owned(),
            ..stacked.plugins[0].clone()
        });
        let mut document =
            OpenDocument::opening(1, PathBuf::from("a.arw"), default_recipe(None), None);
        document.frame = Some(Arc::new(fake_frame()));
        assert!(document.edits.set_discrete(stacked.clone()));
        let mut queue = |document: &mut OpenDocument| {
            let request = PreviewRequest {
                frame: document.frame.clone(),
                recipe: document.edits.recipe().clone(),
                revision: document.edits.revision(),
                options: PreviewOptions::default(),
                plugins: fixture_plugin_set(),
                dragging: document.edits.gesture_active(),
                histogram_always: false,
            };
            drop(runtime.queue_preview(&coordinator, &mut document.preview, &request));
        };
        queue(&mut document);
        assert!(!document.exact_preview_due());

        stacked.light.exposure_ev = 0.5;
        assert!(document.edits.set_during_gesture(stacked));
        queue(&mut document);
        assert!(!document.exact_preview_due(), "still dragging");
        document.edits.finish_gesture();
        assert!(document.exact_preview_due());
        queue(&mut document);
        assert!(!document.exact_preview_due(), "queued");
    }

    #[test]
    fn a_straighten_drag_is_one_undo_step_and_starts_from_the_recipe_before_it() {
        let mut document =
            OpenDocument::opening(1, PathBuf::from("a.arw"), default_recipe(None), None);
        let policy = RawCropPolicy::default();
        assert!(
            !document.straighten(5.0, policy, false),
            "the size is not known yet"
        );
        document.frame = Some(Arc::new(fake_frame()));
        let opened = document.edits.recipe().clone();
        assert!(document.straighten(10.0, policy, true));
        let wide = document.edits.recipe().geometry.crop.expect("chosen crop");
        assert!(document.straighten(3.0, policy, true));
        let narrow = document.edits.recipe().geometry.crop.expect("chosen crop");
        // Dragging back grew the margins in again.
        assert!(narrow.left < wide.left);
        document.edits.finish_gesture();
        assert_eq!(document.edits.recipe().geometry.straighten_degrees, 3.0);
        assert!(document.edits.undo());
        assert_eq!(document.edits.recipe(), &opened);
    }

    #[test]
    fn a_keystone_correction_keeps_the_angle_and_chooses_a_crop() {
        let mut document =
            OpenDocument::opening(1, PathBuf::from("a.arw"), default_recipe(None), None);
        document.frame = Some(Arc::new(fake_frame()));
        let policy = RawCropPolicy::default();
        assert!(document.straighten(2.0, policy, false));
        let keystone = Keystone {
            vertical: 0.4,
            horizontal: 0.0,
        };
        assert!(document.transform(keystone, 2.0, policy, false));
        let geometry = &document.edits.recipe().geometry;
        assert_eq!(geometry.keystone, keystone);
        assert_eq!(geometry.straighten_degrees, 2.0);
        // Straightening again keeps the correction.
        assert!(document.straighten(1.0, policy, false));
        assert_eq!(document.edits.recipe().geometry.keystone, keystone);
        assert!(document.edits.undo());
        assert!(document.edits.undo());
        assert!(document.edits.recipe().geometry.keystone.is_neutral());
    }
}
