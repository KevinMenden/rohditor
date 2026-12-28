//! Gain-map (HDR) export on the GPU: the SDR base and the extended-range rendition are two
//! passes over one developed resident source, and the gain map between them is computed on
//! the CPU by the same code as the CPU reference ([`rohditor_core::gain_map_export_image`]),
//! so there is one gain-map implementation and no parity question about it.
//!
//! The HDR pass reads back the full-resolution rendition as f32 (12 bytes per pixel) next to
//! the 8-bit base (3 bytes per pixel); the CPU reference holds the same f32 image.

use rohditor_core::{GainMapExportImage, PipelineError, gain_map_export_image, linear_headroom};

use super::*;

/// A gain-map export rendered on the GPU, with the costs of its two passes.
pub struct GpuGainMapResult {
    pub image: GainMapExportImage,
    /// The 8-bit SDR base pass; its image is the base of `image`.
    pub base: GpuExportResult<()>,
    /// The extended-range pass; its f32 rendition is dropped once the map is computed.
    pub hdr: GpuExportResult<()>,
    /// Time spent computing the gain map from the two readbacks, on the CPU.
    pub gain_map_time: Duration,
    /// Conservative CPU buffer peak: the HDR pass, with the 8-bit base held through it.
    pub estimated_cpu_bytes: u64,
}

impl GpuExportProcessor {
    /// Render the gain-map export of `recipe`: its 8-bit SDR base in `color_space`, its
    /// extended-range rendition up to `headroom_log2` stops above diffuse white, and the
    /// half-resolution gain map between them, like
    /// [`CpuPipeline::render_gain_map_export`]. The sensor is developed once for both
    /// renditions. Neither is output-sharpened.
    ///
    /// # Errors
    ///
    /// Fails like [`Self::render`], and when the headroom is not a finite, positive number
    /// of stops.
    #[allow(clippy::too_many_arguments)]
    pub fn render_gain_map(
        &mut self,
        cpu: &CpuPipeline,
        frame: &RawFrame,
        recipe: &EditRecipe,
        options: RenderOptions,
        dithering: DitherMode,
        size: OutputSize,
        color_space: ExportColorSpace,
        headroom_log2: f32,
        cancellation: &CancellationToken,
    ) -> Result<GpuGainMapResult, GpuPreviewError> {
        let headroom = linear_headroom(headroom_log2).map_err(input_error)?;
        size.validate().map_err(input_error)?;
        let (full, metrics) =
            self.develop_full_source(cpu, frame, recipe, options, cancellation)?;
        let render = |band, dithering| {
            let output = PassOutput {
                band,
                dithering,
                size,
                sharpening: None,
                color_space: color_space.display(),
            };
            self.render_spatial_source(
                &full,
                recipe,
                options.output_policy,
                output,
                cancellation,
                metrics,
            )
        };
        let base = render(BandOutput::Display(OutputBitDepth::Eight), dithering)?;
        let (base, base_image) = base.into_parts();
        let ExportImage::Rgb8(base_image) = base_image.into_display() else {
            unreachable!("an 8-bit pass reads back 8-bit samples")
        };
        // The base stays in memory through the HDR pass and its f32 readback.
        let hdr_bytes = base_image.data().len() as u64 * 4;
        let estimated_cpu_bytes = base.estimated_cpu_bytes.saturating_add(hdr_bytes);
        if estimated_cpu_bytes > rohditor_core::CPU_WORKING_SET_LIMIT_BYTES as u64 {
            return Err(GpuPreviewError::OverBudget {
                reason: format!(
                    "gain-map export CPU buffers need {estimated_cpu_bytes} bytes, exceeding the CPU working-set budget"
                ),
            });
        }
        let (hdr, hdr_image) =
            render(BandOutput::Extended { headroom }, DitherMode::None)?.into_parts();
        let hdr_image = hdr_image.into_extended();

        let started = Instant::now();
        let image = gain_map_export_image(base_image, &hdr_image, headroom_log2, cancellation)
            .map_err(|error| match error {
                PipelineError::Cancelled => GpuPreviewError::Cancelled,
                error => input_error(error),
            })?;
        Ok(GpuGainMapResult {
            image,
            base,
            hdr,
            gain_map_time: started.elapsed(),
            estimated_cpu_bytes,
        })
    }
}
