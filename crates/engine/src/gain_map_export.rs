//! HDR gain-map JPEG exports, shared by the export worker and the batch runner. They go through
//! the same GPU-with-CPU-fallback route as every other export, with no upscaling, and the
//! render cannot be cancelled part way, so callers check their cancel flag before and after it.

use rohditor_core::{CpuPipeline, ExportFormat, ExportSettings, GainMapExportImage, RenderOptions};
use rohditor_edit::EditRecipe;
use rohditor_gpu::{ExportBackend, ExportRenderError, FallbackExporter};
use rohditor_raw::RawFrame;

use crate::export_processor::Processor;

/// The headroom, in stops above diffuse white, when `settings` ask for a gain-map JPEG.
pub(crate) fn gain_map_headroom(settings: &ExportSettings) -> Option<u8> {
    match settings.format {
        ExportFormat::GainMapJpeg { headroom_stops, .. } => Some(headroom_stops),
        _ => None,
    }
}

/// Render the SDR base and the gain map of `recipe` under `backend`, ready for
/// `export_gain_map_image`, with the processor that rendered them. `on_fallback` hears why
/// the GPU was not used when it was asked for.
#[allow(clippy::too_many_arguments)]
pub(crate) fn render_gain_map(
    exporter: &mut FallbackExporter,
    backend: ExportBackend,
    pipeline: &CpuPipeline,
    frame: &RawFrame,
    recipe: &EditRecipe,
    render_options: RenderOptions,
    settings: &ExportSettings,
    headroom_stops: u8,
    on_fallback: impl FnOnce(&str),
) -> Result<(GainMapExportImage, Processor), ExportRenderError> {
    let rendered = exporter.render_gain_map(
        backend,
        pipeline,
        frame,
        recipe,
        render_options,
        settings.dithering,
        settings.size,
        settings.color_space,
        f32::from(headroom_stops),
        on_fallback,
    )?;
    let processor = Processor::from(&rendered);
    Ok((rendered.into_image(), processor))
}

#[cfg(test)]
mod tests {
    use super::*;
    use rohditor_core::{JPEG_QUALITY_DEFAULT, PngBitDepth};

    #[test]
    fn only_a_gain_map_jpeg_has_a_headroom() {
        let mut settings = ExportSettings {
            format: ExportFormat::GainMapJpeg {
                quality: JPEG_QUALITY_DEFAULT,
                headroom_stops: 3,
            },
            ..ExportSettings::default()
        };
        assert_eq!(gain_map_headroom(&settings), Some(3));
        settings.format = ExportFormat::Jpeg { quality: 90 };
        assert_eq!(gain_map_headroom(&settings), None);
        settings.format = ExportFormat::Png {
            bit_depth: PngBitDepth::Eight,
        };
        assert_eq!(gain_map_headroom(&settings), None);
    }
}
