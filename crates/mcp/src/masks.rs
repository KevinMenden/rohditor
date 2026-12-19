//! What the hosts do for **AI masks**: render a photo's **Proxy**, run the segmentation model on
//! it, and draw a **Mask layer** as a red tint over a preview so an agent can see what it covers.
//!
//! The desktop app makes AI masks through its background `MaskService`; a tool call already runs
//! off the server's async threads and waits for its answer, so here the model is loaded and run
//! right away, once per call. Nothing is cached: a model the user installs or swaps in Settings
//! is used by the next call.

use std::sync::Arc;

use rohditor_core::{
    CancellationToken, CpuPipeline, CpuPreviewWorkspace, MaskProxy, PipelineError, PreviewOptions,
    RenderOptions, render_mask_overlay_from_base, render_mask_proxy,
};
use rohditor_edit::{AiMaskKind, EditRecipe, RasterMask};
use rohditor_engine::coordinator::MASK_PROXY_LONG_EDGE;
use rohditor_engine::mask_inference::MaskModelProvider;
use rohditor_engine::tools::tint_pixels;
use rohditor_image::DisplayRgbImage;
use rohditor_neural::NeuralError;
use rohditor_raw::RawFrame;

use crate::host::HostError;

/// Where a host's segmentation models come from; `None` makes no AI masks.
pub(crate) type MaskModels = Option<Arc<dyn MaskModelProvider>>;

/// The proxy the segmentation model looks at: a neutral render of `frame`, carrying only
/// `recipe`'s white balance and raw settings, as the editor makes it.
pub(crate) fn mask_proxy(
    pipeline: &CpuPipeline,
    frame: &RawFrame,
    recipe: &EditRecipe,
    render: RenderOptions,
    cancel: &CancellationToken,
) -> Result<MaskProxy, PipelineError> {
    let options = PreviewOptions {
        render,
        max_long_edge: MASK_PROXY_LONG_EDGE,
    };
    let base = pipeline.prepare_preview_base(frame, recipe, options, cancel)?;
    render_mask_proxy(
        base.image(),
        base.source_orientation(),
        MASK_PROXY_LONG_EDGE,
        cancel,
    )
}

/// Run the model of `kind` on `proxy`, and map its answer to a raster mask over the developed
/// frame.
pub(crate) fn segment(
    models: &MaskModels,
    proxy: &MaskProxy,
    kind: AiMaskKind,
    cancel: &CancellationToken,
) -> Result<RasterMask, HostError> {
    let Some(models) = models else {
        return Err(HostError::Unsupported(
            "this server was started without the mask models",
        ));
    };
    let neural = |error: NeuralError| match error {
        NeuralError::Cancelled => HostError::Cancelled,
        NeuralError::ModelMissing { path } => HostError::ModelMissing {
            kind: kind.label(),
            path,
        },
        other => HostError::Mask {
            reason: other.to_string(),
        },
    };
    let segmenter = models.load(kind).map_err(neural)?;
    let map = segmenter
        .segment(&proxy.image, &|| cancel.is_cancelled())
        .map_err(neural)?;
    proxy
        .raster_mask(&map, kind)
        .map_err(|error| HostError::Mask {
            reason: error.to_string(),
        })
}

/// `frame` rendered with `recipe`, with mask layer `layer` drawn over it as the editor's red
/// tint at full strength. `Ok(None)` when the recipe has no such layer.
pub(crate) fn render_with_mask(
    pipeline: &CpuPipeline,
    frame: &RawFrame,
    recipe: &EditRecipe,
    options: PreviewOptions,
    layer: u32,
    cancel: &CancellationToken,
) -> Result<Option<DisplayRgbImage<u8>>, PipelineError> {
    if recipe.local.layer(layer).is_none() {
        return Ok(None);
    }
    let base = pipeline.prepare_preview_base(frame, recipe, options, cancel)?;
    let mut image = pipeline
        .render_preview_from_base(
            &base,
            recipe,
            options.render.output_policy,
            &mut CpuPreviewWorkspace::default(),
            cancel,
        )?
        .image;
    let Some(alpha) = render_mask_overlay_from_base(&base, recipe, layer, cancel)? else {
        return Ok(None);
    };
    if (alpha.width(), alpha.height()) != (image.width(), image.height()) {
        return Err(PipelineError::InvalidDimensions {
            width: alpha.width(),
            height: alpha.height(),
            row_stride: alpha.width(),
            reason: format!(
                "the mask overlay does not match the {}x{} preview",
                image.width(),
                image.height()
            ),
        });
    }
    tint(&mut image, alpha.data());
    Ok(Some(image))
}

/// Blends the editor's mask tint into `image`, `alpha` holding one sample per pixel.
fn tint(image: &mut DisplayRgbImage<u8>, alpha: &[u8]) {
    let (width, stride) = (image.width(), image.row_stride());
    let tints = tint_pixels(alpha);
    for (row, tints) in image.data_mut().chunks_mut(stride).zip(tints.chunks(width)) {
        for (pixel, [red, green, blue, strength]) in
            row.as_chunks_mut::<3>().0.iter_mut().zip(tints)
        {
            let share = f32::from(*strength) / 255.0;
            for (channel, target) in pixel.iter_mut().zip([red, green, blue]) {
                let mixed = f32::from(*channel) * (1.0 - share) + f32::from(*target) * share;
                *channel = mixed.round() as u8;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use rohditor_image::DisplayColorSpace;

    use super::*;

    #[test]
    fn the_tint_follows_the_mask_pixel_by_pixel() {
        let pixels = vec![0, 0, 200, 0, 0, 200];
        let mut image =
            DisplayRgbImage::new(2, 1, 6, DisplayColorSpace::SRGB, pixels).expect("image");
        tint(&mut image, &[0, 255]);
        // Unmasked: unchanged. Fully masked: half way to red.
        assert_eq!(image.data(), [0, 0, 200, 128, 0, 100]);
    }
}
