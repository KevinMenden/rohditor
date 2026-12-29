//! A small render of an edited photo for a photo list.
//!
//! It shows what is visible at a few hundred pixels: crop, tone, color, masks, retouching and
//! effects. What only matters near the source scale is left out, because those stages run on the
//! full sensor and would dominate the cost.

use rohditor_demosaic::DemosaicAlgorithm;
use rohditor_edit::{
    CaptureSharpening, Defringe, EditRecipe, FalseColorSuppression, LocalDetail, NoiseReduction,
};
use rohditor_image::DisplayRgbImage;
use rohditor_raw::RawFrame;

use super::camera_source::prepare_camera_source;
use super::prepare::{CpuPreviewWorkspace, prepare_demosaiced_preview_owned};
use super::render::CpuPipeline;
use super::types::{PreviewOptions, RenderOptions};
use crate::base_render::developed_long_edge;
use crate::cpu::raw_crop_dimensions;
use crate::{CancellationToken, OutputGeometry, PipelineError};

/// `recipe` without the detail settings that cannot be seen in a thumbnail: noise reduction,
/// false color, capture sharpening and defringe, for the whole photo and inside masks, and the
/// demosaic method. Recipes that differ only in those have the same thumbnail.
#[must_use]
pub fn thumbnail_recipe(recipe: &EditRecipe) -> EditRecipe {
    let mut recipe = EditRecipe {
        demosaic: None,
        false_color: FalseColorSuppression::default(),
        noise_reduction: NoiseReduction::default(),
        capture_sharpening: CaptureSharpening::default(),
        defringe: Defringe::default(),
        ..recipe.clone()
    };
    for layer in &mut recipe.local.layers {
        layer.settings.detail = LocalDetail::default();
    }
    recipe
}

impl CpuPipeline {
    /// Render `recipe` (reduced to its [`thumbnail_recipe`]) so that the cropped photo's long
    /// edge is about `max_long_edge`, or its full size if that is smaller.
    pub fn render_thumbnail(
        &self,
        frame: &RawFrame,
        recipe: &EditRecipe,
        max_long_edge: usize,
        cancellation: &CancellationToken,
    ) -> Result<DisplayRgbImage<u8>, PipelineError> {
        let recipe = thumbnail_recipe(recipe);
        let options = PreviewOptions {
            render: RenderOptions {
                // The reduction averages many photosites, which hides what a better demosaic
                // would improve.
                demosaic: DemosaicAlgorithm::Bilinear,
                ..RenderOptions::default()
            },
            max_long_edge: frame_long_edge(frame, &recipe, max_long_edge)?,
        };
        // Optics is the most expensive stage at the sensor's size, so the frame is shrunk first.
        let source = prepare_camera_source(self, frame, &recipe, options, false, cancellation)?
            .reduced(cancellation)?
            .capture_cpu(cancellation)?;
        let reconstructed = self.complete_camera_source(source, cancellation)?;
        let base = prepare_demosaiced_preview_owned(reconstructed, &recipe, cancellation)?;
        let rendered = self.render_preview_from_base(
            &base,
            &recipe,
            options.render.output_policy,
            &mut CpuPreviewWorkspace::default(),
            cancellation,
        )?;
        Ok(rendered.image)
    }
}

/// The long edge the whole frame is developed at for a crop of `max_long_edge`.
fn frame_long_edge(
    frame: &RawFrame,
    recipe: &EditRecipe,
    max_long_edge: usize,
) -> Result<usize, PipelineError> {
    let policy = RenderOptions::default().raw_crop_policy;
    let size = raw_crop_dimensions(&frame.info, policy)?;
    let geometry = OutputGeometry::adjusted(size, frame.info.orientation, &recipe.geometry)?;
    Ok(developed_long_edge(size, geometry, max_long_edge))
}
