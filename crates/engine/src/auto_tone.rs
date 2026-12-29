//! Auto tone for a photo and a recipe that no preview shows: the small render, its histogram and
//! [`rohditor_core::auto_tone`], for presets that ask for it and for agents.
//!
//! Rendering takes a while, in which the photo's edits may change. [`MeasuredTone`] remembers
//! which ones were measured, and refuses to join others.

use std::path::Path;
use std::sync::Arc;

use rohditor_core::{
    CancellationToken, CpuPipeline, Histogram, LutSet, PipelineError, PreviewOptions,
    RenderOptions, auto_tone,
};
use rohditor_edit::{EditRecipe, RenderingAdjustments};
use rohditor_raw::{RawDecoder, RawFrame};

use crate::camera_look::fit_missing_look;
use crate::camera_look_cache::CameraLookCache;
use crate::presets::with_auto_tone_of;

/// Long edge of the render whose histogram is measured.
const MEASURED_LONG_EDGE: usize = 1024;

/// What Auto tone found for one photo, waiting to join its edits.
#[derive(Debug, Clone, PartialEq)]
pub struct MeasuredTone {
    /// The photo's edits when it was measured.
    edits: EditRecipe,
    /// The recipe with the found tone; `None` when there was nothing to measure.
    toned: Option<EditRecipe>,
}

impl MeasuredTone {
    /// `toned` is the result of Auto tone for a photo that had `edits`, perhaps measured with
    /// some of them left out.
    #[must_use]
    pub fn new(edits: EditRecipe, toned: Option<EditRecipe>) -> Self {
        Self { edits, toned }
    }

    /// Whether the photo had nothing to measure, so its own tone stays.
    #[must_use]
    pub fn found_nothing(&self) -> bool {
        self.toned.is_none()
    }

    /// `current` with the found tone, or `None` when the edits changed since the photo was
    /// measured. The fitted camera look and the noise reduction may differ: both can arrive by
    /// themselves shortly after a photo was opened, and `current` keeps its own.
    #[must_use]
    pub fn join(&self, current: &EditRecipe) -> Option<EditRecipe> {
        let measured = EditRecipe {
            noise_reduction: current.noise_reduction,
            rendering: RenderingAdjustments {
                camera_tone: current.rendering.camera_tone.clone(),
                ..self.edits.rendering.clone()
            },
            ..self.edits.clone()
        };
        if measured != *current {
            return None;
        }
        let toned = self.toned.as_ref();
        Some(toned.map_or_else(
            || current.clone(),
            |toned| with_auto_tone_of(current, toned),
        ))
    }
}

/// Renders photos to measure their tone.
#[derive(Clone)]
pub struct ToneMeter {
    pub decoder: Arc<dyn RawDecoder>,
    pub pipeline: CpuPipeline,
    /// With the app's default demosaic; an edit that names a method is measured with its own.
    pub render_options: RenderOptions,
    /// Where fitted camera looks are kept; `None` fits the look for every measurement.
    pub camera_look_cache: Option<CameraLookCache>,
}

impl ToneMeter {
    /// `recipe` with Auto tone run on it, for the decoded photo at `path`. `luts` holds the LUT
    /// of `recipe`. `None` when the photo has nothing to measure, for example when it is black.
    ///
    /// # Errors
    ///
    /// When the photo cannot be rendered or `cancel` is cancelled.
    pub fn auto_tone(
        &self,
        path: &Path,
        frame: &RawFrame,
        recipe: &EditRecipe,
        luts: &LutSet,
        cancel: &CancellationToken,
    ) -> Result<Option<EditRecipe>, PipelineError> {
        // Rendered and worked out with the photo's camera look, which the edit may not hold and
        // does not get here.
        let mut shown = recipe.clone();
        fit_missing_look(
            self.camera_look_cache.as_ref(),
            &self.pipeline,
            path,
            frame,
            || self.decoder.embedded_preview(path),
            &mut shown,
            cancel,
        );
        cancel.checkpoint()?;
        let options = PreviewOptions {
            render: self.pipeline.options_for(&shown, self.render_options),
            max_long_edge: MEASURED_LONG_EDGE,
        };
        let pipeline = self.pipeline.clone().with_luts(luts.clone());
        let rendered = pipeline.render_preview(frame, &shown, options)?;
        cancel.checkpoint()?;
        let histogram = Histogram::from_display_rgb8(&rendered.image);
        Ok(auto_tone(&shown, &histogram, luts).map(|mut toned| {
            (toned.rendering.camera_tone).clone_from(&recipe.rendering.camera_tone);
            toned
        }))
    }
}
