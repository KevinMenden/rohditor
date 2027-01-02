//! Developing a smart preview: the stages up to area reduction, stopped before white balance.

use rohditor_camera_profile::CAMERA_PROFILE_EVALUATOR_VERSION;
use rohditor_demosaic::DemosaicAlgorithm;
use rohditor_edit::{CameraProfileSelection, EditRecipe};
use rohditor_raw::RawFrame;
use rohditor_smartpreview::{MAX_LONG_EDGE, SmartPreview, SmartPreviewMetadata};

use super::render::CpuPipeline;
use super::types::{PreviewOptions, RenderOptions};
use crate::cpu::raw_crop_dimensions;
use crate::{CancellationToken, PipelineError, upstream_hash};

impl CpuPipeline {
    /// Develop the smart preview of a photo: its camera-native pixels after highlight handling,
    /// demosaic, detail, optics, defringe and area reduction, as `recipe` sets them.
    ///
    /// `default_demosaic` is for a recipe that names no method.
    ///
    /// The rest of the recipe is not in the pixels. White balance is a partial exception: with
    /// [`HighlightMethod::Clip`](rohditor_edit::HighlightMethod::Clip) the clipping levels follow
    /// it, so a later white balance finds highlights clipped for this one. The separate noise
    /// reduction and sharpening of mask layers need the full-size image and are left out.
    ///
    /// # Errors
    ///
    /// Returns [`PipelineError`] for the same reasons as
    /// [`Self::prepare_preview_reconstruction`], and when the camera metadata cannot be stored.
    pub fn develop_smart_preview(
        &self,
        frame: &RawFrame,
        recipe: &EditRecipe,
        default_demosaic: DemosaicAlgorithm,
        cancellation: &CancellationToken,
    ) -> Result<SmartPreview, PipelineError> {
        let options = PreviewOptions {
            render: self.options_for(
                recipe,
                RenderOptions {
                    demosaic: default_demosaic,
                    ..RenderOptions::default()
                },
            ),
            max_long_edge: MAX_LONG_EDGE,
        };
        let (source_width, source_height) =
            raw_crop_dimensions(&frame.info, options.render.raw_crop_policy)?;
        let developed =
            self.prepare_preview_reconstruction(frame, recipe, options, cancellation)?;
        let demosaic = self.demosaic_key(recipe, options.render.demosaic);
        let metadata = SmartPreviewMetadata {
            camera: developed.calibration,
            source_orientation: developed.source_orientation,
            source_width,
            source_height,
            camera_profile_key: camera_profile_text(&recipe.color.camera_profile),
            upstream_hash: upstream_hash(recipe, &demosaic),
            demosaic,
            starting_chroma: None,
        };
        Ok(SmartPreview::new(developed.image, metadata)?)
    }

    /// Stable name of the demosaic that develops `recipe` in this pipeline, for [`upstream_hash`].
    /// For the neural one it includes the model of the recipe, which is loaded for that.
    #[must_use]
    pub fn demosaic_key(&self, recipe: &EditRecipe, demosaic: DemosaicAlgorithm) -> String {
        let name = demosaic.stable_name();
        if demosaic != DemosaicAlgorithm::Neural {
            return name.to_owned();
        }
        self.neural_model_id(recipe).map_or_else(
            || name.to_owned(),
            |model| format!("{name}/v{}/{}", model.contract_version, model.sha256_hex()),
        )
    }
}

/// Names the camera profile in a file. Unlike [`crate::CameraProfileKey`], an in-process cache
/// key, it is the same in every build.
fn camera_profile_text(selection: &CameraProfileSelection) -> String {
    let version = CAMERA_PROFILE_EVALUATOR_VERSION;
    match selection {
        CameraProfileSelection::Automatic => format!("automatic/v{version}"),
        CameraProfileSelection::Matrix(profile) => {
            format!("matrix/v{version}/{}", profile.source_sha256)
        }
    }
}

#[cfg(test)]
mod tests {
    use crate::{
        AREA_REDUCTION_ALGORITHM_VERSION, CAPTURE_SHARPENING_ALGORITHM_VERSION,
        CLIP_ALGORITHM_VERSION, DEFRINGE_ALGORITHM_VERSION, FALSE_COLOR_ALGORITHM_VERSION,
        NOISE_REDUCTION_ALGORITHM_VERSION, OPPOSED_ALGORITHM_VERSION, OPTICS_ALGORITHM_VERSION,
        SMART_PREVIEW_PIPELINE_VERSION,
    };

    /// When this fails, raise `SMART_PREVIEW_PIPELINE_VERSION` and update both sides here.
    #[test]
    fn a_new_algorithm_version_raises_the_smart_preview_version() {
        let algorithms = [
            u32::from(CLIP_ALGORITHM_VERSION),
            u32::from(OPPOSED_ALGORITHM_VERSION),
            u32::from(FALSE_COLOR_ALGORITHM_VERSION),
            u32::from(NOISE_REDUCTION_ALGORITHM_VERSION),
            u32::from(CAPTURE_SHARPENING_ALGORITHM_VERSION),
            OPTICS_ALGORITHM_VERSION,
            u32::from(DEFRINGE_ALGORITHM_VERSION),
            u32::from(AREA_REDUCTION_ALGORITHM_VERSION),
        ];
        assert_eq!(
            (SMART_PREVIEW_PIPELINE_VERSION, algorithms),
            (3, [2, 5, 1, 1, 1, 3, 2, 1])
        );
    }
}
