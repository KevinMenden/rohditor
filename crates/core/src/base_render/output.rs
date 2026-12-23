//! The last part of every sRGB preview: adjustments, effects and output conversion.

use std::time::{Duration, Instant};

use rohditor_edit::EditRecipe;
use rohditor_image::{DisplayRgbImage, LinearRgbImage, Orientation};

use super::LocalWork;
use crate::cpu::{
    DisplayOutput, Rendition, apply_adjustments_with_local, apply_effects, render_display,
};
use crate::loaded_assets::LoadedAssets;
use crate::{
    CancellationToken, GamutMappingDiagnostics, OutputGeometry, OutputPolicy, PipelineError,
};

/// An sRGB image, and how long its two stages took.
pub(crate) struct RenderedOutput {
    pub(crate) image: DisplayRgbImage<u8>,
    pub(crate) gamut_diagnostics: GamutMappingDiagnostics,
    pub(crate) adjustments: Duration,
    pub(crate) output_conversion: Duration,
}

/// Turn a base into display RGB, using `working` (which holds the base's pixels) as scratch.
pub(crate) fn render_output(
    working: &mut LinearRgbImage<f32>,
    mut geometry: OutputGeometry,
    recipe: &EditRecipe,
    local: &LocalWork,
    assets: &LoadedAssets,
    output_policy: OutputPolicy,
    cancellation: &CancellationToken,
) -> Result<RenderedOutput, PipelineError> {
    let adjustments_started = Instant::now();
    apply_adjustments_with_local(
        working,
        recipe,
        local.stage.as_ref(),
        Rendition::Sdr,
        assets,
        cancellation,
    )?;
    apply_effects(working, &mut geometry, &recipe.effects, cancellation)?;
    let adjustments = adjustments_started.elapsed();

    let output_started = Instant::now();
    let (image, gamut_diagnostics) = render_display(
        working,
        &DisplayOutput::srgb(geometry, output_policy),
        cancellation,
    )?;
    Ok(RenderedOutput {
        image,
        gamut_diagnostics,
        adjustments,
        output_conversion: output_started.elapsed(),
    })
}

pub(crate) fn output_geometry(
    image: &LinearRgbImage<f32>,
    source_orientation: Orientation,
    recipe: &EditRecipe,
) -> Result<OutputGeometry, PipelineError> {
    let developed = (image.width(), image.height());
    OutputGeometry::adjusted(developed, source_orientation, &recipe.geometry)
}
