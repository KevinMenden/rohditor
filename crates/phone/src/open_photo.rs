//! The one photo that is open in the viewer, and its edit.

use std::sync::{Mutex, MutexGuard, PoisonError};
use std::time::Instant;

use rohditor_core::{
    CancellationToken, Histogram, LutSet, OutputPolicy, PipelineError, auto_tone, before_recipe,
    render_from_smart_preview, smart_preview_dimensions, unedited_recipe,
};
use rohditor_edit::{EditRecipe, GeometryAdjustments};
use rohditor_image::{DisplayRgbImage, ImageError, Orientation, allocate_zeroed_u8};
use rohditor_sidecar::{PhotoId, SidecarError, delete_conflict_copies, save_recipe_over};
use rohditor_smartpreview::{
    SmartPreview, SmartPreviewError, read_smart_preview, read_smart_preview_metadata,
    smart_preview_path,
};

use crate::api::{Adjustment, CropState, EditLock, EditState, RenderedPhoto};
use crate::copied_edit::{self, CopiedEdit};
use crate::crop::{CropCanvas, CropSource};
use crate::edit_history::EditHistory;
use crate::library::{StoredEdit, stored_edit};
use crate::{adjustments, lut};

/// Size at which Auto tone measures the photo, the same as for presets on the desktop.
const MEASURED_LONG_EDGE: u32 = 1024;

/// Why a photo cannot be shown.
#[derive(Debug, thiserror::Error)]
pub(crate) enum PhotoError {
    #[error("the photo has no file name")]
    NoFileName,
    #[error(transparent)]
    SmartPreview(#[from] SmartPreviewError),
    #[error(transparent)]
    Render(#[from] PipelineError),
    #[error(transparent)]
    Image(#[from] ImageError),
}

/// A decoded smart preview with the edit to show.
///
/// Only the edit changes, behind a lock that is never held for long: the dial can be moved while
/// the previous value still renders or is saved.
#[cfg_attr(feature = "uniffi", derive(uniffi::Object))]
pub struct OpenPhoto {
    id: PhotoId,
    preview: SmartPreview,
    /// What a reset goes back to. Only the settings the phone can change matter.
    defaults: EditRecipe,
    edit_lock: Option<EditLock>,
    /// The LUTs of the edit and of those pasted over it, as far as they are here.
    luts: Mutex<LutSet>,
    history: Mutex<EditHistory>,
    /// The edit in the sidecar, as this photo last read or wrote it. Held while writing, so that a later save never ends up below an
    /// earlier one.
    saved: Mutex<EditRecipe>,
    crop_source: CropSource,
}

impl OpenPhoto {
    pub(crate) fn load(id: &PhotoId) -> Result<Self, PhotoError> {
        let path = smart_preview_path(id.path()).ok_or(PhotoError::NoFileName)?;
        let preview = read_smart_preview(&path)?;
        let StoredEdit { recipe, lock } = stored_edit(id, preview.metadata());
        // Fail to open, not at every render, if the geometry is invalid.
        smart_preview_dimensions(&preview, &recipe)?;
        let metadata = preview.metadata();
        let crop_source = CropSource {
            size: (metadata.source_width, metadata.source_height),
            orientation: metadata.source_orientation,
        };
        Ok(Self {
            id: id.clone(),
            defaults: adjustments::defaults(&preview.metadata().camera, &recipe),
            preview,
            edit_lock: lock,
            luts: Mutex::new(lut::add(LutSet::default(), id, &recipe)),
            saved: Mutex::new(recipe.clone()),
            history: Mutex::new(EditHistory::new(recipe)),
            crop_source,
        })
    }

    /// Whether the edit or the smart preview on disk is no longer the one this photo last read or
    /// wrote, or its LUT has arrived.
    pub(crate) fn differs_from_disk(&self) -> bool {
        let metadata = smart_preview_path(self.id.path())
            .and_then(|path| read_smart_preview_metadata(&path).ok());
        // One that is gone or damaged is no reason to stop showing this one.
        let Some(metadata) = metadata else {
            return false;
        };
        let saved = locked(&self.saved);
        let stored = stored_edit(&self.id, &metadata);
        metadata != *self.preview.metadata()
            || stored.recipe != *saved
            || stored.lock != self.edit_lock
            || self.has_lut_arrived(&saved)
    }

    /// Whether the LUT of `recipe` is here now, but not in this photo yet.
    fn has_lut_arrived(&self, recipe: &EditRecipe) -> bool {
        let is_missing = |luts: &LutSet| lut::missing(luts, recipe).is_some();
        is_missing(&locked(&self.luts))
            && !is_missing(&lut::add(LutSet::default(), &self.id, recipe))
    }

    /// Returns whether they were deleted, which needs that this edit is still the one on disk.
    pub(crate) fn delete_other_versions(&self, known: usize) -> Result<bool, SidecarError> {
        let saved = locked(&self.saved);
        delete_conflict_copies(&self.id, known, |stored| match stored {
            Some(recipe) => *recipe == *saved,
            None => unedited_recipe(self.preview.metadata().starting_chroma) == *saved,
        })
    }

    pub(crate) const fn id(&self) -> &PhotoId {
        &self.id
    }

    pub(crate) fn dimensions(&self) -> (u32, u32) {
        smart_preview_dimensions(&self.preview, locked(&self.history).recipe())
            // A smart preview is at most 2560 pixels long.
            .map(|(width, height)| (width as u32, height as u32))
            // Only for a crop of less than a pixel, which cannot be rendered either.
            .unwrap_or((1, 1))
    }

    /// The **Before** of the photo, against its default recipe as on the desktop. Of what the phone
    /// can change, only the crop and how the photo is turned are in it.
    fn before_recipe(&self) -> EditRecipe {
        before_recipe(locked(&self.history).recipe(), self.defaults.clone())
    }

    pub(crate) fn render_rgb(&self, long_edge: u32) -> Result<DisplayRgbImage<u8>, PhotoError> {
        let recipe = locked(&self.history).recipe().clone();
        self.render_recipe(&recipe, long_edge)
    }

    fn render_recipe(
        &self,
        recipe: &EditRecipe,
        long_edge: u32,
    ) -> Result<DisplayRgbImage<u8>, PhotoError> {
        // A copy of the references to them, to not hold the lock.
        let luts = locked(&self.luts).clone();
        Ok(render_from_smart_preview(
            &self.preview,
            recipe,
            long_edge as usize,
            OutputPolicy::default(),
            &luts,
            &CancellationToken::new(),
        )?)
    }

    pub(crate) fn render_rgba(&self, long_edge: u32) -> Result<RenderedPhoto, PhotoError> {
        timed_rgba(|| self.render_rgb(long_edge))
    }

    pub(crate) fn render_before_rgba(&self, long_edge: u32) -> Result<RenderedPhoto, PhotoError> {
        timed_rgba(|| self.render_recipe(&self.before_recipe(), long_edge))
    }

    pub(crate) fn render_uncropped_rgba(
        &self,
        long_edge: u32,
    ) -> Result<RenderedPhoto, PhotoError> {
        let mut recipe = locked(&self.history).recipe().clone();
        recipe.geometry.crop = None;
        recipe.effects.vignette.amount = 0.0;
        timed_rgba(|| self.render_recipe(&recipe, long_edge))
    }

    pub(crate) const fn lock_reason(&self) -> Option<EditLock> {
        self.edit_lock
    }

    pub(crate) fn missing_lut_name(&self) -> Option<String> {
        let history = locked(&self.history);
        lut::missing(&locked(&self.luts), history.recipe()).map(str::to_owned)
    }

    pub(crate) fn has_own_look(&self) -> bool {
        copied_edit::has_look(locked(&self.history).recipe(), &self.defaults)
    }

    pub(crate) fn copied_edit(&self) -> CopiedEdit {
        CopiedEdit::of(locked(&self.history).recipe(), &self.defaults)
    }

    /// Give the photo the look of `edit` as one undo step, and return the name of the LUT that had to be
    /// left out.
    pub(crate) fn paste_edit(&self, edit: &CopiedEdit) -> Option<String> {
        // Read without the lock, because it may take long.
        let luts = edit.add_lut(locked(&self.luts).clone(), &self.id);
        // Before the edit that needs it.
        locked(&self.luts).clone_from(&luts);
        self.change(|history, _| history.set(edit.paste_onto(history.recipe(), &luts)));
        edit.left_out_lut(&luts)
    }

    pub(crate) fn current_edit_state(&self) -> EditState {
        let history = locked(&self.history);
        EditState {
            adjustments: adjustments::states(history.recipe(), &self.defaults),
            black_and_white: history.recipe().color.black_and_white.enabled,
            can_undo: history.can_undo(),
            can_redo: history.can_redo(),
        }
    }

    pub(crate) fn current_crop_state(&self) -> CropState {
        CropCanvas::new(&locked(&self.history).recipe().geometry, self.crop_source).state()
    }

    /// Give the geometry that `change` makes of the current one to `apply`, unless the edit is locked.
    pub(crate) fn change_crop(
        &self,
        apply: impl FnOnce(&mut EditHistory, EditRecipe),
        change: impl FnOnce(CropCanvas<'_>) -> GeometryAdjustments,
    ) {
        self.change(|history, _| {
            let mut recipe = history.recipe().clone();
            recipe.geometry = change(CropCanvas::new(&recipe.geometry, self.crop_source));
            apply(history, recipe);
        });
    }

    /// Always from the crop before the drag, which would otherwise stay as small as the furthest angle on
    /// the way made it.
    pub(crate) fn straighten(&self, degrees: f64) {
        self.change(|history, _| {
            let mut recipe = history.before_drag().clone();
            recipe.geometry =
                CropCanvas::new(&recipe.geometry, self.crop_source).straightened(degrees);
            history.drag(recipe);
        });
    }

    pub(crate) fn reorient(&self, change: Orientation) {
        self.change_crop(EditHistory::set, |canvas| canvas.reoriented(change));
    }

    /// Change the edit, unless it is locked.
    pub(crate) fn change(&self, change: impl FnOnce(&mut EditHistory, &EditRecipe)) {
        if self.edit_lock.is_none() {
            change(&mut locked(&self.history), &self.defaults);
        }
    }

    pub(crate) fn drag(&self, adjustment: Adjustment, value: f64) {
        self.change(|history, defaults| {
            history.drag(adjustment.with_value(history.recipe(), defaults, value));
        });
    }

    pub(crate) fn change_black_and_white(&self, enabled: bool) {
        self.change(|history, _| {
            let mut recipe = history.recipe().clone();
            recipe.color.black_and_white.enabled = enabled;
            history.set(recipe);
        });
    }

    pub(crate) fn reset(&self, adjustments: &[Adjustment]) {
        self.change(|history, defaults| {
            history.set(adjustments::reset(history.recipe(), defaults, adjustments));
        });
    }

    /// Set the light from a small render of the photo, as one undo step. Returns whether that changed the
    /// edit: not if there is nothing to measure, as in a black photo, or if the edit was changed while it
    /// was measured.
    ///
    /// The photo is measured as the phone shows it. An edit without a fitted **Camera look** has the typical
    /// one here, while the desktop fits it first and may so come to other values.
    pub(crate) fn set_auto_tone(&self) -> Result<bool, PhotoError> {
        if self.edit_lock.is_some() {
            return Ok(false);
        }
        let measured = locked(&self.history).recipe().clone();
        let luts = locked(&self.luts).clone();
        let image = self.render_recipe(&measured, MEASURED_LONG_EDGE)?;
        let toned = auto_tone(&measured, &Histogram::from_display_rgb8(&image), &luts);
        Ok(toned.is_some_and(|toned| self.replace_edit(&measured, toned)))
    }

    /// Change the edit from `measured` to `next` as one undo step, unless it is another one by now. Returns
    /// whether the edit changed.
    fn replace_edit(&self, measured: &EditRecipe, next: EditRecipe) -> bool {
        let mut is_changed = false;
        self.change(|history, _| {
            if history.recipe() == measured && next != *measured {
                history.set(next);
                is_changed = true;
            }
        });
        is_changed
    }

    /// Save the edit if it changed. An edit that somebody else wrote to the sidecar since, such as
    /// a sync, stays in it as a snapshot.
    pub(crate) fn write_sidecar(&self) -> Result<(), SidecarError> {
        let mut saved = locked(&self.saved);
        let recipe = locked(&self.history).recipe().clone();
        if recipe != *saved {
            save_recipe_over(&self.id, &recipe, Some(&*saved))?;
            *saved = recipe;
        }
        Ok(())
    }
}

/// Neither lock guards anything that a panic could leave half done.
fn locked<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

/// The image of `render` for the app, with the time it took.
fn timed_rgba(
    render: impl FnOnce() -> Result<DisplayRgbImage<u8>, PhotoError>,
) -> Result<RenderedPhoto, PhotoError> {
    let started = Instant::now();
    let image = render()?;
    let rgba = to_rgba(&image)?;
    Ok(RenderedPhoto {
        width: image.width() as u32,
        height: image.height() as u32,
        rgba,
        render_micros: u32::try_from(started.elapsed().as_micros()).unwrap_or(u32::MAX),
    })
}

/// Opaque RGBA rows, the layout both apps draw.
fn to_rgba(image: &DisplayRgbImage<u8>) -> Result<Vec<u8>, ImageError> {
    let row = image.width() * 3;
    // At most 2560 pixels a side, so this cannot overflow.
    let mut rgba = allocate_zeroed_u8(image.width() * image.height() * 4)?;
    let rows = image.data().chunks(image.row_stride());
    for (source, target) in rows.zip(rgba.chunks_exact_mut(image.width() * 4)) {
        let pixels = source[..row].as_chunks::<3>().0;
        for (&[red, green, blue], pixel) in pixels.iter().zip(target.as_chunks_mut::<4>().0) {
            *pixel = [red, green, blue, u8::MAX];
        }
    }
    Ok(rgba)
}

#[cfg(test)]
mod tests {
    use rohditor_core::default_recipe;
    use rohditor_edit::{
        EdgeRefinement, LocalAdjustments, LocalSettings, LutLook, MaskLayer, NormalizedCropRect,
        Parameter, WhiteBalance,
    };
    use rohditor_lut::{content_hash, shared_lut_path};
    use rohditor_sidecar::marks::{ColorLabel, PhotoMarks, PickFlag};
    use rohditor_sidecar::{
        CHANGED_EDIT_NAME, create_copy, load_edit, load_marks, load_recipe, load_snapshots,
        save_recipe, sidecar_path, update_marks,
    };

    use super::*;
    use crate::api::{AdjustmentState, CropRect, SmartPreviewStatus};
    use crate::library;
    use crate::test_support::{HEIGHT, WIDTH, write_smart_preview, write_unedited_smart_preview};

    fn mean(photo: &RenderedPhoto) -> f64 {
        let sum: u64 = photo.rgba.iter().map(|&byte| u64::from(byte)).sum();
        sum as f64 / photo.rgba.len() as f64
    }

    #[test]
    fn a_photo_opens_with_its_saved_edit_and_renders_at_the_asked_size() {
        let folder = tempfile::tempdir().expect("scratch folder");
        let id = PhotoId::original(folder.path().join("a.ARW"));
        write_smart_preview(&id);
        let plain = OpenPhoto::load(&id).expect("open");
        // The test photo is turned by 90 degrees.
        let (width, height) = (HEIGHT as u32, WIDTH as u32);
        assert_eq!(plain.dimensions(), (width, height));
        let full = plain.render_rgba(4000).expect("render");
        assert_eq!((full.width, full.height), (width, height));
        assert_eq!(full.rgba.len(), WIDTH * HEIGHT * 4);
        assert!(full.rgba.as_chunks::<4>().0.iter().all(|p| p[3] == 255));
        let small = plain.render_rgba(height / 2).expect("render");
        assert_eq!((small.width, small.height), (width / 2, height / 2));

        let mut recipe = EditRecipe::default();
        recipe.light.exposure_ev = 1.0;
        recipe.geometry.crop = Some(NormalizedCropRect {
            left: 0.0,
            top: 0.0,
            right: 1.0,
            bottom: 0.5,
        });
        save_recipe(&id, &recipe).expect("save");
        let edited = OpenPhoto::load(&id).expect("open");
        assert_eq!(edited.dimensions(), (width, height / 2));
        assert!(mean(&edited.render_rgba(4000).expect("render")) > mean(&full) + 5.0);
    }

    #[test]
    fn an_unedited_photo_has_the_white_balance_of_the_camera() {
        let folder = tempfile::tempdir().expect("scratch folder");
        let id = PhotoId::original(folder.path().join("a.ARW"));
        write_smart_preview(&id);
        let unedited = OpenPhoto::load(&id).expect("open");
        let unedited = unedited.render_rgba(4000).expect("render");

        let mut recipe = default_recipe(None);
        recipe.color.white_balance = WhiteBalance::AsShot;
        save_recipe(&id, &recipe).expect("save");
        let as_shot = OpenPhoto::load(&id).expect("open");
        assert_eq!(
            unedited.rgba,
            as_shot.render_rgba(4000).expect("render").rgba
        );
    }

    #[test]
    fn the_first_edit_keeps_the_automatic_noise_reduction() {
        let folder = tempfile::tempdir().expect("scratch folder");
        let id = PhotoId::original(folder.path().join("a.ARW"));
        write_unedited_smart_preview(&id, Some(0.25));
        let status = || library::read(&id).smart_preview;
        assert_eq!(status(), SmartPreviewStatus::Current);

        let photo = OpenPhoto::load(&id).expect("open");
        photo.drag(Adjustment::Exposure, 1.0);
        photo.reset(&Adjustment::all());
        photo.drag(Adjustment::Exposure, 2.0);
        photo.write_sidecar().expect("save");
        let saved = load_recipe(&id).expect("load").expect("an edit");
        assert_eq!(saved.noise_reduction.chroma, 0.25);
        assert_eq!(status(), SmartPreviewStatus::Current);
    }

    #[test]
    fn a_photo_without_a_smart_preview_cannot_be_opened() {
        let id = PhotoId::original("/nowhere/a.ARW");
        assert!(matches!(
            OpenPhoto::load(&id),
            Err(PhotoError::SmartPreview(_))
        ));
    }

    fn state(photo: &OpenPhoto, adjustment: Adjustment) -> AdjustmentState {
        let state = photo.current_edit_state();
        let mut states = state.adjustments.into_iter();
        states
            .find(|state| state.adjustment == adjustment)
            .expect("a slider")
    }

    /// An edit as the desktop may have saved it, with settings the phone has no controls for.
    fn desktop_edit() -> EditRecipe {
        let mut recipe = default_recipe(None);
        recipe.light.exposure_ev = -0.5;
        recipe.color.grading.shadows[2] = 0.2;
        recipe.noise_reduction.luminance = 0.4;
        recipe.effects.vignette.midpoint = 0.7;
        recipe.effects.grain.amount = 0.1;
        recipe.geometry.crop = Some(NormalizedCropRect {
            left: 0.1,
            top: 0.0,
            right: 0.9,
            bottom: 0.5,
        });
        recipe.local = LocalAdjustments {
            layers: vec![MaskLayer {
                id: 1,
                name: "Sky".to_owned(),
                enabled: true,
                opacity: 0.5,
                components: Vec::new(),
                refine: EdgeRefinement::default(),
                settings: LocalSettings::default(),
            }],
        };
        recipe
    }

    #[test]
    fn an_edit_from_the_desktop_goes_there_and_back_with_only_the_sliders_changed() {
        let folder = tempfile::tempdir().expect("scratch folder");
        let id = PhotoId::original(folder.path().join("a.ARW"));
        write_smart_preview(&id);
        let desktop = desktop_edit();
        save_recipe(&id, &desktop).expect("save");
        // The phone does not show them.
        let marks = PhotoMarks {
            rating: 4,
            label: Some(ColorLabel::Green),
            flag: PickFlag::Picked,
        };
        update_marks(&id, |_| marks).expect("mark");

        let photo = OpenPhoto::load(&id).expect("open");
        assert_eq!(state(&photo, Adjustment::Exposure).value, -0.5);
        let before = photo.render_rgba(4000).expect("render");
        let values = [
            (Adjustment::Exposure, 1.0),
            (Adjustment::Contrast, 0.25),
            (Adjustment::Highlights, -0.5),
            (Adjustment::Shadows, 0.75),
            (Adjustment::Temperature, 5000.0),
            (Adjustment::Tint, 0.125),
            (Adjustment::Saturation, 1.5),
            (Adjustment::Whites, 0.375),
            (Adjustment::Blacks, -0.25),
            (Adjustment::Vibrance, 0.625),
            (Adjustment::Texture, -0.125),
            (Adjustment::Clarity, 0.1875),
            (Adjustment::Dehaze, 0.0625),
            (Adjustment::Vignette, -0.375),
        ];
        assert_eq!(values.len(), Adjustment::WITHOUT_MIXER.len());
        for (adjustment, value) in values {
            photo.drag(adjustment, value);
            photo.change(|history, _| history.finish_drag());
        }
        assert!(mean(&photo.render_rgba(4000).expect("render")) > mean(&before) + 5.0);
        photo.write_sidecar().expect("save");

        let mut expected = desktop;
        expected.light.exposure_ev = 1.0;
        expected.light.contrast = 0.25;
        expected.light.highlights = -0.5;
        expected.light.shadows = 0.75;
        expected.color.white_balance = WhiteBalance::TemperatureTint {
            temperature: 5000.0,
            tint: 0.125,
        };
        expected.color.saturation = 1.5;
        expected.light.whites = 0.375;
        expected.light.blacks = -0.25;
        expected.color.vibrance = 0.625;
        expected.presence.texture = -0.125;
        expected.presence.clarity = 0.1875;
        expected.presence.dehaze = 0.0625;
        expected.effects.vignette.amount = -0.375;
        assert_eq!(load_recipe(&id).expect("load"), Some(expected));
        assert_eq!(load_marks(&id).expect("load"), marks);
        assert!(load_edit(&id).expect("load").modified.is_some());
        let reopened = OpenPhoto::load(&id).expect("open");
        for (adjustment, value) in values {
            assert_eq!(state(&reopened, adjustment).value, value);
        }
    }

    #[test]
    fn a_photo_shows_its_lut_once_it_is_here_and_keeps_it_when_it_is_edited() {
        let folder = tempfile::tempdir().expect("scratch folder");
        let id = PhotoId::original(folder.path().join("a.ARW"));
        write_smart_preview(&id);
        let plain = OpenPhoto::load(&id).expect("open");
        assert_eq!(plain.missing_lut_name(), None);

        let black = format!("LUT_3D_SIZE 2\n{}", "0 0 0\n".repeat(8));
        let look = LutLook {
            name: "Night".to_owned(),
            content_hash: content_hash(black.as_bytes()),
            amount: 1.0,
        };
        let recipe = EditRecipe {
            lut: Some(look.clone()),
            ..default_recipe(None)
        };
        save_recipe(&id, &recipe).expect("save");
        let without = OpenPhoto::load(&id).expect("open");
        assert_eq!(without.missing_lut_name().as_deref(), Some("Night"));
        assert!(mean(&without.render_rgba(100).expect("render")) > 64.0);

        let file = shared_lut_path(folder.path(), &look.content_hash);
        std::fs::write(&file, &black[..20]).expect("half a file");
        assert!(!without.differs_from_disk());
        std::fs::write(&file, &black).expect("the whole file");
        assert!(without.differs_from_disk());
        let with = OpenPhoto::load(&id).expect("open");
        assert_eq!(with.missing_lut_name(), None);
        assert!(!with.differs_from_disk());
        // Only the opacity is left.
        assert_eq!(mean(&with.render_rgba(100).expect("render")), 63.75);

        for (photo, exposure) in [(without, 1.0), (with, 2.0)] {
            photo.drag(Adjustment::Exposure, exposure);
            photo.reset(&[Adjustment::Contrast]);
            photo.write_sidecar().expect("save");
            let saved = load_recipe(&id).expect("load").expect("an edit");
            assert_eq!(saved.light.exposure_ev, exposure as f32);
            assert_eq!(saved.lut.as_ref(), Some(&look));
        }
    }

    #[test]
    fn auto_sets_the_light_in_one_step_and_a_second_time_changes_nothing() {
        let folder = tempfile::tempdir().expect("scratch folder");
        let id = PhotoId::original(folder.path().join("a.ARW"));
        write_smart_preview(&id);
        let mut edit = desktop_edit();
        edit.light.exposure_ev = -2.0;
        save_recipe(&id, &edit).expect("save");
        let photo = OpenPhoto::load(&id).expect("open");

        assert!(photo.set_auto_tone().expect("auto"));
        let toned = locked(&photo.history).recipe().clone();
        assert!(toned.light.exposure_ev > -1.0, "{:?}", toned.light);
        // Nothing else.
        let mut expected = edit.clone();
        expected.light.exposure_ev = toned.light.exposure_ev;
        expected.light.shadows = toned.light.shadows;
        expected.light.highlights = toned.light.highlights;
        expected.light.blacks = toned.light.blacks;
        assert_eq!(toned, expected);

        assert!(!photo.set_auto_tone().expect("auto"));
        assert_eq!(*locked(&photo.history).recipe(), toned);
        photo.undo();
        assert_eq!(*locked(&photo.history).recipe(), edit);
        assert!(!photo.current_edit_state().can_undo, "one step");
    }

    #[test]
    fn a_change_made_while_auto_measures_wins() {
        let folder = tempfile::tempdir().expect("scratch folder");
        let id = PhotoId::original(folder.path().join("a.ARW"));
        write_smart_preview(&id);
        let photo = OpenPhoto::load(&id).expect("open");
        let measured = locked(&photo.history).recipe().clone();
        let mut toned = measured.clone();
        toned.light.exposure_ev = 1.0;

        photo.drag(Adjustment::Contrast, 0.5);
        let dragged = locked(&photo.history).recipe().clone();
        assert!(!photo.replace_edit(&measured, toned.clone()));
        assert_eq!(*locked(&photo.history).recipe(), dragged);
        photo.undo();
        photo.undo();
        assert!(photo.replace_edit(&measured, toned.clone()));
        assert_eq!(*locked(&photo.history).recipe(), toned);
    }

    #[test]
    fn auto_changes_nothing_in_a_black_photo() {
        let folder = tempfile::tempdir().expect("scratch folder");
        let id = PhotoId::original(folder.path().join("a.ARW"));
        write_smart_preview(&id);
        let black = format!("LUT_3D_SIZE 2\n{}", "0 0 0\n".repeat(8));
        let look = LutLook {
            name: "Night".to_owned(),
            content_hash: content_hash(black.as_bytes()),
            amount: 1.0,
        };
        std::fs::write(shared_lut_path(folder.path(), &look.content_hash), &black).expect("LUT");
        let mut edit = default_recipe(None);
        edit.lut = Some(look);
        save_recipe(&id, &edit).expect("save");
        let photo = OpenPhoto::load(&id).expect("open");

        assert!(!photo.set_auto_tone().expect("auto"));
        assert_eq!(*locked(&photo.history).recipe(), edit);
        assert!(!photo.current_edit_state().can_undo);
    }

    /// The largest difference of a byte.
    fn furthest(a: &RenderedPhoto, b: &RenderedPhoto) -> Option<u8> {
        assert_eq!((a.width, a.height), (b.width, b.height));
        let pairs = a.rgba.iter().zip(&b.rgba);
        pairs.map(|(a, b)| a.abs_diff(*b)).max()
    }

    #[test]
    fn the_before_keeps_the_crop_and_rotation_but_not_the_edit() {
        let folder = tempfile::tempdir().expect("scratch folder");
        let id = PhotoId::original(folder.path().join("a.ARW"));
        write_smart_preview(&id);
        let mut edit = desktop_edit();
        edit.presence.clarity = 0.1;
        edit.geometry.straighten_degrees = 3.0;
        edit.geometry.crop = Some(NormalizedCropRect {
            left: 0.2,
            top: 0.2,
            right: 0.8,
            bottom: 0.6,
        });
        save_recipe(&id, &edit).expect("save");
        let photo = OpenPhoto::load(&id).expect("open");

        let recipe = photo.before_recipe();
        assert_eq!(recipe.geometry, edit.geometry);
        // Already in the pixels of the smart preview.
        assert_eq!(recipe.noise_reduction, edit.noise_reduction);
        assert_eq!(recipe.light, photo.defaults.light);
        assert_eq!(recipe.color, photo.defaults.color);
        assert_eq!(recipe.presence, photo.defaults.presence);
        assert!(recipe.local.layers.is_empty());

        let before = photo.render_before_rgba(4000).expect("render");
        assert_eq!((before.width, before.height), photo.dimensions());
        photo.drag(Adjustment::Exposure, 2.0);
        assert_eq!(photo.before_recipe(), recipe);
        let edited = photo.render_rgba(4000).expect("render");
        assert!(mean(&edited) > mean(&before) + 5.0);
    }

    #[test]
    fn a_crop_changes_the_size_of_the_photo_and_its_before_also_when_it_is_undone() {
        let folder = tempfile::tempdir().expect("scratch folder");
        let id = PhotoId::original(folder.path().join("a.ARW"));
        write_smart_preview(&id);
        let mut edit = default_recipe(None);
        edit.effects.vignette.amount = -1.0;
        save_recipe(&id, &edit).expect("save");
        let photo = OpenPhoto::load(&id).expect("open");
        let (width, height) = (HEIGHT as u32, WIDTH as u32);
        let sizes = || {
            let shown = photo.render_rgba(4000).expect("render");
            let before = photo.render_before_rgba(4000).expect("render");
            assert_eq!((shown.width, shown.height), photo.dimensions());
            assert_eq!((before.width, before.height), photo.dimensions());
            photo.dimensions()
        };
        let uncropped = || photo.render_uncropped_rgba(4000).expect("render").rgba;
        let whole = uncropped();
        assert!(
            whole != photo.render_rgba(4000).expect("render").rgba,
            "no vignette"
        );
        let state = photo.current_crop_state();
        // The desktop has it twice as large.
        assert_eq!(
            (state.canvas_width, state.canvas_height),
            (width * 2, height * 2)
        );

        let rect = CropRect {
            left: 0.25,
            top: 0.0,
            right: 0.75,
            bottom: 0.25,
        };
        photo.drag_crop(rect, false);
        photo.drag_crop(
            CropRect {
                bottom: 0.5,
                ..rect
            },
            false,
        );
        photo.finish_drag();
        assert_eq!(sizes(), (width / 2, height / 2));
        assert!(uncropped() == whole);
        assert_eq!(
            library::read(&id).smart_preview,
            SmartPreviewStatus::Current
        );
        photo.write_sidecar().expect("save");
        let saved = load_recipe(&id).expect("load").expect("an edit");
        edit.geometry.crop = Some(
            CropRect {
                bottom: 0.5,
                ..rect
            }
            .into(),
        );
        assert_eq!(saved, edit);

        photo.reset_crop();
        assert_eq!(sizes(), (width, height));
        photo.undo();
        assert_eq!(sizes(), (width / 2, height / 2));
        photo.undo();
        assert_eq!(sizes(), (width, height));
        assert!(!photo.current_edit_state().can_undo, "one drag is one step");
    }

    #[test]
    fn a_photo_is_straightened_turned_and_mirrored_in_one_step_each() {
        let folder = tempfile::tempdir().expect("scratch folder");
        let id = PhotoId::original(folder.path().join("a.ARW"));
        write_smart_preview(&id);
        let mut edit = default_recipe(None);
        let crop = CropRect {
            left: 0.0,
            top: 0.1,
            right: 0.8,
            bottom: 0.9,
        };
        edit.geometry.crop = Some(crop.into());
        save_recipe(&id, &edit).expect("save");
        let photo = OpenPhoto::load(&id).expect("open");
        let uncropped = || photo.render_uncropped_rgba(4000).expect("render");
        let straight = uncropped();

        // The way there does not matter, only where the dial stops.
        for degrees in [1.0, 30.0, 2.0] {
            photo.drag_straighten(degrees);
        }
        photo.finish_drag();
        let canvas = (WIDTH * 2, HEIGHT * 2);
        // The camera took it upright.
        let expected = edit.geometry.straightened((canvas.1, canvas.0), 2.0);
        assert_ne!(expected.crop, edit.geometry.crop);
        photo.write_sidecar().expect("save");
        let saved = || load_recipe(&id).expect("load").expect("an edit").geometry;
        assert_eq!(saved(), expected);
        let tilted = uncropped();
        assert_eq!(
            (tilted.width, tilted.height),
            (straight.width, straight.height)
        );
        assert!(tilted.rgba != straight.rgba);

        photo.rotate_counterclockwise();
        let turned = uncropped();
        assert_eq!((turned.width, turned.height), (tilted.height, tilted.width));
        photo.mirror();
        let state = photo.current_crop_state();
        assert_eq!(
            (state.canvas_width, state.canvas_height),
            (canvas.0 as u32, canvas.1 as u32)
        );
        assert_eq!(state.straighten_degrees, -2.0);
        let shown = photo.render_rgba(4000).expect("render");
        let before = photo.render_before_rgba(4000).expect("render");
        assert_eq!((shown.width, shown.height), photo.dimensions());
        assert_eq!((before.width, before.height), photo.dimensions());
        photo.write_sidecar().expect("save");
        let source = Orientation::Rotate90;
        assert_eq!(
            saved(),
            expected
                .reoriented(source, Orientation::Rotate270)
                .reoriented(source, Orientation::HorizontalFlip)
        );
        // The pixels of the smart preview are from before all that.
        assert_eq!(
            library::read(&id).smart_preview,
            SmartPreviewStatus::Current
        );

        photo.reset_crop();
        assert!(uncropped().rgba == straight.rgba);
        assert!(!photo.current_crop_state().is_changed);
        for _ in 0..4 {
            photo.undo();
        }
        assert_eq!(photo.current_crop_state().rect, crop);
        assert!(!photo.current_edit_state().can_undo);
    }

    #[test]
    fn a_virtual_copy_has_a_before_with_its_own_crop() {
        let folder = tempfile::tempdir().expect("scratch folder");
        let id = PhotoId::original(folder.path().join("a.ARW"));
        write_smart_preview(&id);
        save_recipe(&id, &default_recipe(None)).expect("save");
        let copy = create_copy(&id).expect("copy");
        save_recipe(&copy, &desktop_edit()).expect("save");

        let photo = OpenPhoto::load(&id).expect("open");
        let copy = OpenPhoto::load(&copy).expect("open");
        assert_eq!(copy.before_recipe().geometry, desktop_edit().geometry);
        assert_ne!(copy.dimensions(), photo.dimensions());
        let before = copy.render_before_rgba(4000).expect("render");
        assert_eq!((before.width, before.height), copy.dimensions());
    }

    #[test]
    fn the_before_of_an_unedited_photo_looks_the_same() {
        let folder = tempfile::tempdir().expect("scratch folder");
        let id = PhotoId::original(folder.path().join("a.ARW"));
        write_unedited_smart_preview(&id, Some(0.25));
        let photo = OpenPhoto::load(&id).expect("open");
        assert_eq!(photo.before_recipe().noise_reduction.chroma, 0.25);
        let shown = photo.render_rgba(4000).expect("render");
        let before = photo.render_before_rgba(4000).expect("render");
        // The Before has the camera's white balance as a temperature and tint.
        let furthest = furthest(&shown, &before);
        assert!(furthest <= Some(1), "{furthest:?}");
    }

    #[test]
    fn a_reset_puts_the_sliders_back_and_leaves_the_other_edits() {
        let folder = tempfile::tempdir().expect("scratch folder");
        let id = PhotoId::original(folder.path().join("a.ARW"));
        write_smart_preview(&id);
        save_recipe(&id, &desktop_edit()).expect("save");
        let photo = OpenPhoto::load(&id).expect("open");
        photo.drag(Adjustment::Contrast, 9.0);
        assert_eq!(state(&photo, Adjustment::Contrast).value, 1.0, "clamped");
        photo.reset(&[Adjustment::Exposure]);
        assert!(!state(&photo, Adjustment::Exposure).changed);
        assert!(state(&photo, Adjustment::Contrast).changed);

        for adjustment in Adjustment::all() {
            photo.drag(adjustment, state(&photo, adjustment).maximum);
        }
        let sliders = photo.current_edit_state();
        assert!(sliders.adjustments.iter().all(|slider| slider.changed));
        photo.reset(&Adjustment::all());
        let sliders = photo.current_edit_state();
        assert!(sliders.adjustments.iter().all(|slider| !slider.changed));
        photo.write_sidecar().expect("save");
        let mut expected = desktop_edit();
        expected.light.exposure_ev = 0.0;
        expected.color.white_balance = photo.defaults.color.white_balance;
        assert_eq!(load_recipe(&id).expect("load"), Some(expected));

        // Each drag, and each reset.
        for _ in 0..4 {
            assert!(photo.current_edit_state().can_undo);
            photo.change(|history, _| history.undo());
        }
        assert!(!photo.current_edit_state().can_undo);
        photo.write_sidecar().expect("save");
        assert_eq!(load_recipe(&id).expect("load"), Some(desktop_edit()));
    }

    #[test]
    fn black_and_white_is_one_undo_step_and_changes_only_its_flag() {
        let folder = tempfile::tempdir().expect("scratch folder");
        let id = PhotoId::original(folder.path().join("a.ARW"));
        write_smart_preview(&id);
        let mut initial = desktop_edit();
        initial.color.black_and_white.mixer[3] = 0.75;
        save_recipe(&id, &initial).expect("save");
        let photo = OpenPhoto::load(&id).expect("open");
        let before = locked(&photo.history).recipe().clone();
        let color = photo.render_rgba(100).expect("render").rgba;
        assert!(!photo.current_edit_state().black_and_white);

        photo.change_black_and_white(true);
        let mut expected = before.clone();
        expected.color.black_and_white.enabled = true;
        assert_eq!(locked(&photo.history).recipe(), &expected);
        assert!(photo.current_edit_state().black_and_white);
        assert!(photo.current_edit_state().can_undo);
        assert_ne!(photo.render_rgba(100).expect("render").rgba, color);

        // Setting the mode again is no new step, so one undo restores the color photo.
        photo.change_black_and_white(true);
        photo.change(|history, _| history.undo());
        assert_eq!(locked(&photo.history).recipe(), &before);
        assert!(!photo.current_edit_state().can_undo);
        assert_eq!(photo.render_rgba(100).expect("render").rgba, color);

        photo.change(|history, _| history.redo());
        assert_eq!(locked(&photo.history).recipe(), &expected);
        photo.write_sidecar().expect("save");
        assert_eq!(load_recipe(&id).expect("load"), Some(expected));
    }

    #[test]
    fn black_and_white_hides_color_controls_without_resetting_their_values() {
        let folder = tempfile::tempdir().expect("scratch folder");
        let id = PhotoId::original(folder.path().join("a.ARW"));
        write_smart_preview(&id);
        let mut initial = default_recipe(None);
        initial.color.saturation = 0.65;
        initial.color.vibrance = 0.35;
        initial.color.hsl.channels[4].hue = 0.25;
        initial.color.black_and_white.enabled = true;
        initial.color.black_and_white.mixer[2] = -0.4;
        save_recipe(&id, &initial).expect("save");
        let photo = OpenPhoto::load(&id).expect("open");

        let edit_state = photo.current_edit_state();
        assert!(edit_state.black_and_white);
        // The mixer is hidden too.
        assert_eq!(
            edit_state.adjustments.len(),
            Adjustment::WITHOUT_MIXER.len() - 2
        );
        assert!(edit_state.adjustments.iter().all(|state| !matches!(
            state.adjustment,
            Adjustment::Saturation | Adjustment::Vibrance
        )));

        photo.reset(&Adjustment::all());
        let reset = locked(&photo.history).recipe().clone();
        assert_eq!(reset.color.saturation, initial.color.saturation);
        assert_eq!(reset.color.vibrance, initial.color.vibrance);
        assert_eq!(reset.color.hsl, initial.color.hsl);
        assert_eq!(reset.color.black_and_white, initial.color.black_and_white);

        photo.change_black_and_white(false);
        assert_eq!(
            state(&photo, Adjustment::Saturation).value,
            f64::from(initial.color.saturation)
        );
        assert_eq!(
            state(&photo, Adjustment::Vibrance).value,
            f64::from(initial.color.vibrance)
        );
        let recipe = locked(&photo.history).recipe().clone();
        assert!(!recipe.color.black_and_white.enabled);
        assert_eq!(
            recipe.color.black_and_white.mixer,
            initial.color.black_and_white.mixer
        );
    }

    #[test]
    fn every_slider_changes_the_photo() {
        let folder = tempfile::tempdir().expect("scratch folder");
        let id = PhotoId::original(folder.path().join("a.ARW"));
        write_smart_preview(&id);
        let mut recipe = default_recipe(None);
        for adjustment in Adjustment::WITHOUT_MIXER {
            // The blacks only change what is dark, and the whites what is bright.
            let is_dark = adjustment == Adjustment::Blacks;
            recipe.light.exposure_ev = if is_dark { -2.0 } else { 2.0 };
            save_recipe(&id, &recipe).expect("save");
            let photo = OpenPhoto::load(&id).expect("open");
            let before = photo.render_rgba(4000).expect("render").rgba;
            photo.drag(adjustment, state(&photo, adjustment).maximum);
            let after = photo.render_rgba(4000).expect("render").rgba;
            // Without all the pixels in the message.
            assert!(after != before, "{adjustment:?}");
        }
    }

    #[test]
    fn every_mixer_slider_changes_its_own_color_as_the_desktop_names_it() {
        let folder = tempfile::tempdir().expect("scratch folder");
        let id = PhotoId::original(folder.path().join("a.ARW"));
        write_smart_preview(&id);
        let photo = OpenPhoto::load(&id).expect("open");
        let before = photo.render_rgba(4000).expect("render").rgba;
        let names: Vec<_> = Parameter::all()
            .filter(|parameter| parameter.name().starts_with("color.hsl."))
            .collect();
        let mixer = Adjustment::all().split_off(Adjustment::WITHOUT_MIXER.len());
        assert_eq!(mixer.len(), names.len());
        for (index, (&adjustment, parameter)) in mixer.iter().zip(&names).enumerate() {
            let Adjustment::Mixer { color, setting } = adjustment else {
                panic!("{adjustment:?} is not of the mixer");
            };
            let name = format!("color.hsl.{color:?}.{setting:?}").to_lowercase();
            assert_eq!(parameter.name(), name);
            let value = (index + 1) as f64 / 32.0;
            photo.drag(adjustment, value);
            let recipe = locked(&photo.history).recipe().clone();
            assert_eq!(f64::from(parameter.get(&recipe, &photo.defaults)), value);
        }
        assert!(photo.render_rgba(4000).expect("render").rgba != before);

        photo.reset(&mixer);
        assert!(photo.render_rgba(4000).expect("render").rgba == before);
    }

    #[test]
    fn an_unedited_photo_starts_at_the_cameras_white_balance_and_is_only_saved_once_changed() {
        let folder = tempfile::tempdir().expect("scratch folder");
        let id = PhotoId::original(folder.path().join("a.ARW"));
        write_smart_preview(&id);
        let photo = OpenPhoto::load(&id).expect("open");
        let sliders = photo.current_edit_state();
        assert!(sliders.adjustments.iter().all(|slider| !slider.changed));
        let as_shot = photo.render_rgba(4000).expect("render").rgba;

        // The sliders stand for the balance that is shown.
        let temperature = state(&photo, Adjustment::Temperature).value;
        photo.drag(Adjustment::Temperature, temperature + 500.0);
        assert_eq!(state(&photo, Adjustment::Temperature).initial, temperature);
        assert_ne!(temperature, 6500.0);
        photo.drag(Adjustment::Temperature, temperature);
        let same = photo.render_rgba(4000).expect("render").rgba;
        let furthest = as_shot.iter().zip(&same).map(|(a, b)| a.abs_diff(*b)).max();
        assert!(furthest <= Some(1), "{furthest:?}");

        photo.change(|history, _| history.undo());
        photo.write_sidecar().expect("nothing to save");
        assert!(!sidecar_path(&id).expect("path").exists());
        photo.drag(Adjustment::Shadows, 0.5);
        photo.write_sidecar().expect("save");
        let saved = load_recipe(&id).expect("load").expect("an edit");
        assert_eq!(saved.light.shadows, 0.5);
        assert_eq!(saved.color.white_balance, WhiteBalance::AsShot);
    }

    #[test]
    fn an_edit_that_arrives_while_the_photo_is_open_is_kept_as_a_snapshot() {
        let folder = tempfile::tempdir().expect("scratch folder");
        let edited = PhotoId::original(folder.path().join("a.ARW"));
        let unedited = PhotoId::original(folder.path().join("b.ARW"));
        save_recipe(&edited, &EditRecipe::default()).expect("save");
        for id in [&edited, &unedited] {
            write_smart_preview(id);
            let photo = OpenPhoto::load(id).expect("open");
            photo.drag(Adjustment::Exposure, 1.0);
            photo.write_sidecar().expect("save");
            let snapshots = || load_snapshots(id).expect("snapshots").snapshots;
            assert!(snapshots().is_empty(), "our own edits need none");

            assert!(!photo.differs_from_disk());
            save_recipe(id, &desktop_edit()).expect("save on the desktop");
            assert!(photo.differs_from_disk());
            photo.write_sidecar().expect("nothing to save");
            assert_eq!(load_recipe(id).expect("load"), Some(desktop_edit()));
            photo.drag(Adjustment::Exposure, 2.0);
            photo.write_sidecar().expect("save");
            let saved = load_recipe(id).expect("load").expect("an edit");
            assert_eq!(saved.light.exposure_ev, 2.0);
            let kept = snapshots();
            assert_eq!(kept.len(), 1);
            assert_eq!(kept[0].name, CHANGED_EDIT_NAME);
            assert_eq!(kept[0].recipe, desktop_edit());
        }
    }

    #[test]
    fn only_the_version_that_is_shown_can_be_kept() {
        let folder = tempfile::tempdir().expect("scratch folder");
        for name in ["unedited.ARW", "edited.ARW"] {
            let id = PhotoId::original(folder.path().join(name));
            write_smart_preview(&id);
            if name == "edited.ARW" {
                save_recipe(&id, &desktop_edit()).expect("save");
            }
            let copy = folder.path().join(format!("{name}.conflict-x.rohdit"));
            std::fs::write(&copy, "{}").expect("write");
            let shown = OpenPhoto::load(&id).expect("open");
            assert!(!shown.delete_other_versions(2).expect("one is new"));
            assert!(shown.delete_other_versions(1).expect("delete"));
            assert!(!copy.exists());

            std::fs::write(&copy, "{}").expect("write");
            save_recipe(&id, &EditRecipe::default()).expect("a sync brings an edit");
            assert!(!shown.delete_other_versions(1).expect("another edit"));
            assert!(copy.exists());
        }
    }

    #[test]
    fn a_sidecar_that_is_newer_or_damaged_is_never_written() {
        let folder = tempfile::tempdir().expect("scratch folder");
        let id = PhotoId::original(folder.path().join("a.ARW"));
        write_smart_preview(&id);
        let path = save_recipe(&id, &desktop_edit()).expect("save");
        let newer = std::fs::read_to_string(&path).expect("read").replacen(
            "\"format_version\": 1",
            "\"format_version\": 9999",
            1,
        );
        for (content, lock, exposure) in [
            (newer.as_str(), EditLock::NewerVersion, -0.5),
            ("not json", EditLock::Unreadable, 0.0),
        ] {
            std::fs::write(&path, content).expect("write");
            let photo = OpenPhoto::load(&id).expect("open");
            assert_eq!(photo.lock_reason(), Some(lock));
            assert_eq!(state(&photo, Adjustment::Exposure).value, exposure);
            photo.drag(Adjustment::Exposure, 2.0);
            photo.reset(&Adjustment::all());
            photo.reset_crop();
            photo.change_black_and_white(true);
            assert_eq!(state(&photo, Adjustment::Exposure).value, exposure);
            assert!(!photo.current_edit_state().black_and_white);
            photo.write_sidecar().expect("nothing to save");
            assert_eq!(std::fs::read_to_string(&path).expect("read"), content);
        }
    }
}
