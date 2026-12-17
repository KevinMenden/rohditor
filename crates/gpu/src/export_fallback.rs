//! Full-resolution export with an explicit GPU-or-CPU backend policy.
//!
//! Applications share this instead of each re-implementing device creation,
//! failure recovery, and the CPU reference fallback.

use rohditor_core::{
    CancellationToken, CpuPipeline, DitherMode, ExportColorSpace, ExportRenderResult,
    GainMapExportImage, GainMapRenderResult, OutputBitDepth, OutputSharpening, OutputSize,
    PipelineError, RenderOptions, upscale_export_image,
};
use rohditor_edit::EditRecipe;
use rohditor_neural::Upscaler;
use rohditor_raw::RawFrame;
use thiserror::Error;

use crate::{
    GpuCapabilities, GpuExportProcessor, GpuExportResult, GpuGainMapResult, GpuPreviewError,
};

/// Which processor an export may use.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ExportBackend {
    Cpu,
    /// Try the GPU, then fall back to the CPU reference path.
    PreferGpu,
    /// Fail instead of falling back.
    RequireGpu,
}

/// The completed export and the backend that produced it.
// The GPU result is large, but a render is rare and short-lived.
#[allow(clippy::large_enum_variant)]
pub enum ExportRender {
    Gpu {
        result: GpuExportResult,
        capabilities: GpuCapabilities,
    },
    Cpu {
        result: ExportRenderResult,
        /// Why the GPU was skipped, when it was attempted.
        gpu_error: Option<String>,
    },
}

impl ExportRender {
    pub fn into_image(self) -> rohditor_core::ExportImage {
        match self {
            Self::Gpu { result, .. } => result.image,
            Self::Cpu { result, .. } => result.image,
        }
    }
}

/// A completed gain-map (HDR) export and the backend that produced it.
// The results are large, but a render is rare and short-lived.
#[allow(clippy::large_enum_variant)]
pub enum GainMapRender {
    Gpu {
        result: GpuGainMapResult,
        capabilities: GpuCapabilities,
    },
    Cpu {
        result: GainMapRenderResult,
        /// Why the GPU was skipped, when it was attempted.
        gpu_error: Option<String>,
    },
}

impl GainMapRender {
    pub fn into_image(self) -> GainMapExportImage {
        match self {
            Self::Gpu { result, .. } => result.image,
            Self::Cpu { result, .. } => result.image,
        }
    }
}

/// The outcome of offering a render to the GPU.
enum Attempt<T> {
    Gpu(T, GpuCapabilities),
    /// The CPU renders it; the reason when the GPU was attempted.
    Cpu {
        gpu_error: Option<String>,
    },
}

#[derive(Debug, Error)]
pub enum ExportRenderError {
    #[error("GPU export was required: {0}")]
    GpuRequired(String),
    #[error(transparent)]
    Cpu(#[from] PipelineError),
}

/// Reusable exporter that owns a lazily created headless GPU device.
///
/// A failed render drops the device so the next export creates a fresh one.
#[derive(Default)]
pub struct FallbackExporter {
    gpu: Option<Result<GpuExportProcessor, String>>,
}

impl FallbackExporter {
    /// Drop any cached device, e.g. after a panic during rendering.
    pub fn reset(&mut self) {
        self.gpu = None;
    }

    /// Render under `backend`. `on_fallback` runs with the GPU failure reason
    /// just before the CPU path starts, so callers can report progress.
    #[allow(clippy::too_many_arguments)]
    pub fn render(
        &mut self,
        backend: ExportBackend,
        pipeline: &CpuPipeline,
        frame: &RawFrame,
        recipe: &EditRecipe,
        options: RenderOptions,
        bit_depth: OutputBitDepth,
        dithering: DitherMode,
        size: OutputSize,
        sharpening: Option<OutputSharpening>,
        color_space: ExportColorSpace,
        on_fallback: impl FnOnce(&str),
    ) -> Result<ExportRender, ExportRenderError> {
        self.render_with_upscale(
            backend,
            pipeline,
            frame,
            recipe,
            options,
            bit_depth,
            dithering,
            size,
            sharpening,
            color_space,
            None,
            &|| false,
            on_fallback,
            || {},
        )
    }

    /// Render under `backend` and optionally run post-render AI upscaling
    /// (`upscaler`). When upscaling is active, the base render produces a clean
    /// 16-bit sRGB image without dithering or output sharpening, and color-space
    /// conversion, sharpening, and final quantization happen after upscaling.
    #[allow(clippy::too_many_arguments)]
    pub fn render_with_upscale(
        &mut self,
        backend: ExportBackend,
        pipeline: &CpuPipeline,
        frame: &RawFrame,
        recipe: &EditRecipe,
        options: RenderOptions,
        bit_depth: OutputBitDepth,
        dithering: DitherMode,
        size: OutputSize,
        sharpening: Option<OutputSharpening>,
        color_space: ExportColorSpace,
        upscaler: Option<&Upscaler>,
        cancelled: &(dyn Fn() -> bool + Sync),
        on_fallback: impl FnOnce(&str),
        on_upscale: impl FnOnce(),
    ) -> Result<ExportRender, ExportRenderError> {
        if cancelled() {
            return Err(ExportRenderError::Cpu(PipelineError::Cancelled));
        }

        let (render_depth, render_dithering, render_sharpening, render_color_space) =
            if upscaler.is_some() {
                (
                    OutputBitDepth::Sixteen,
                    DitherMode::None,
                    None,
                    ExportColorSpace::Srgb,
                )
            } else {
                (bit_depth, dithering, sharpening, color_space)
            };

        let rendered = self.render_base(
            backend,
            pipeline,
            frame,
            recipe,
            options,
            render_depth,
            render_dithering,
            size,
            render_sharpening,
            render_color_space,
            on_fallback,
        )?;

        let Some(upscaler) = upscaler else {
            return Ok(rendered);
        };
        if cancelled() {
            return Err(ExportRenderError::Cpu(PipelineError::Cancelled));
        }
        on_upscale();

        Ok(match rendered {
            ExportRender::Gpu {
                mut result,
                capabilities,
            } => {
                result.image = upscale_export_image(
                    result.image,
                    upscaler,
                    color_space,
                    sharpening,
                    bit_depth,
                    dithering,
                    cancelled,
                )?;
                ExportRender::Gpu {
                    result,
                    capabilities,
                }
            }
            ExportRender::Cpu {
                mut result,
                gpu_error,
            } => {
                result.image = upscale_export_image(
                    result.image,
                    upscaler,
                    color_space,
                    sharpening,
                    bit_depth,
                    dithering,
                    cancelled,
                )?;
                ExportRender::Cpu { result, gpu_error }
            }
        })
    }

    #[allow(clippy::too_many_arguments)]
    fn render_base(
        &mut self,
        backend: ExportBackend,
        pipeline: &CpuPipeline,
        frame: &RawFrame,
        recipe: &EditRecipe,
        options: RenderOptions,
        bit_depth: OutputBitDepth,
        dithering: DitherMode,
        size: OutputSize,
        sharpening: Option<OutputSharpening>,
        color_space: ExportColorSpace,
        on_fallback: impl FnOnce(&str),
    ) -> Result<ExportRender, ExportRenderError> {
        let attempt = self.try_gpu(backend, recipe, on_fallback, |gpu| {
            gpu.render(
                pipeline,
                frame,
                recipe,
                options,
                bit_depth,
                dithering,
                size,
                sharpening,
                color_space,
                &CancellationToken::new(),
            )
        })?;
        let gpu_error = match attempt {
            Attempt::Gpu(result, capabilities) => {
                return Ok(ExportRender::Gpu {
                    result,
                    capabilities,
                });
            }
            Attempt::Cpu { gpu_error } => gpu_error,
        };
        let result = pipeline.render_export(
            frame,
            recipe,
            options,
            bit_depth,
            dithering,
            size,
            sharpening,
            color_space,
        )?;
        Ok(ExportRender::Cpu { result, gpu_error })
    }

    /// Render the gain-map (HDR) export of `recipe` under `backend`, `headroom_log2` stops
    /// above diffuse white; see [`CpuPipeline::render_gain_map_export`]. `on_fallback` runs
    /// like in [`Self::render`].
    #[allow(clippy::too_many_arguments)]
    pub fn render_gain_map(
        &mut self,
        backend: ExportBackend,
        pipeline: &CpuPipeline,
        frame: &RawFrame,
        recipe: &EditRecipe,
        options: RenderOptions,
        dithering: DitherMode,
        size: OutputSize,
        color_space: ExportColorSpace,
        headroom_log2: f32,
        on_fallback: impl FnOnce(&str),
    ) -> Result<GainMapRender, ExportRenderError> {
        let attempt = self.try_gpu(backend, recipe, on_fallback, |gpu| {
            gpu.render_gain_map(
                pipeline,
                frame,
                recipe,
                options,
                dithering,
                size,
                color_space,
                headroom_log2,
                &CancellationToken::new(),
            )
        })?;
        let gpu_error = match attempt {
            Attempt::Gpu(result, capabilities) => {
                return Ok(GainMapRender::Gpu {
                    result,
                    capabilities,
                });
            }
            Attempt::Cpu { gpu_error } => gpu_error,
        };
        let result = pipeline.render_gain_map_export(
            frame,
            recipe,
            options,
            dithering,
            size,
            color_space,
            headroom_log2,
        )?;
        Ok(GainMapRender::Cpu { result, gpu_error })
    }

    /// Offer `render` to the GPU under `backend`. When the CPU has to render instead,
    /// `on_fallback` hears why first; a GPU-required export fails with that reason.
    fn try_gpu<T>(
        &mut self,
        backend: ExportBackend,
        recipe: &EditRecipe,
        on_fallback: impl FnOnce(&str),
        render: impl FnOnce(&mut GpuExportProcessor) -> Result<T, GpuPreviewError>,
    ) -> Result<Attempt<T>, ExportRenderError> {
        if backend == ExportBackend::Cpu {
            return Ok(Attempt::Cpu { gpu_error: None });
        }
        // A CPU-only stage is a routing choice, not a GPU failure: skip the
        // GPU without touching (or discarding) its device.
        let error = match rohditor_core::cpu_only_stage_reason(recipe) {
            Some(reason) => reason.to_owned(),
            None => match self.render_gpu(render) {
                Ok((result, capabilities)) => return Ok(Attempt::Gpu(result, capabilities)),
                Err(error) => error,
            },
        };
        if backend == ExportBackend::RequireGpu {
            return Err(ExportRenderError::GpuRequired(error));
        }
        on_fallback(&error);
        Ok(Attempt::Cpu {
            gpu_error: Some(error),
        })
    }

    fn render_gpu<T>(
        &mut self,
        render: impl FnOnce(&mut GpuExportProcessor) -> Result<T, GpuPreviewError>,
    ) -> Result<(T, GpuCapabilities), String> {
        let gpu = self
            .gpu
            .get_or_insert_with(|| GpuExportProcessor::headless().map_err(|e| e.to_string()))
            .as_mut()
            .map_err(|error| error.clone())?;
        let capabilities = gpu.capabilities().clone();
        match render(gpu) {
            Ok(result) => Ok((result, capabilities)),
            Err(error) => {
                // A failed device must not poison later exports. A routing answer (an image
                // that does not fit, or edits the GPU lacks) is no device failure, so the
                // device stays for the next export.
                if !error.is_routing() {
                    self.gpu = None;
                }
                Err(error.to_string())
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use rohditor_image::Orientation;

    use super::*;
    use crate::preview::test_support::synthetic_frame;

    /// A CPU-only stage (here presence) must route to the CPU without touching a GPU device,
    /// and must fail a GPU-required export instead of silently rendering it on the CPU.
    #[test]
    fn a_cpu_only_stage_never_reaches_the_gpu() {
        let mut recipe = EditRecipe::default();
        recipe.presence.clarity = 0.5;
        assert_cpu_only_routing(&recipe, "clarity");
    }

    /// A plugin edit is such a stage too: an export never renders without it unnoticed.
    #[test]
    fn a_plugin_edit_never_reaches_the_gpu() {
        let mut recipe = EditRecipe::default();
        recipe.plugins.push(rohditor_edit::PluginEdit {
            instance_id: "mix".to_owned(),
            plugin_id: "rohditor.bw-mixer".to_owned(),
            contribution: "bw-mixer".to_owned(),
            plugin_version: "0.1.0".to_owned(),
            enabled: true,
            params: Default::default(),
        });
        assert_cpu_only_routing(&recipe, "plugin");
    }

    fn assert_cpu_only_routing(recipe: &EditRecipe, reason_word: &str) {
        let frame = synthetic_frame(Orientation::Normal);
        let render = |backend| {
            let mut fallback = None;
            let result = FallbackExporter::default().render(
                backend,
                &CpuPipeline::default(),
                &frame,
                recipe,
                RenderOptions::default(),
                OutputBitDepth::Eight,
                DitherMode::None,
                OutputSize::Original,
                None,
                ExportColorSpace::Srgb,
                |reason| fallback = Some(reason.to_owned()),
            );
            (result, fallback)
        };

        let (result, reported) = render(ExportBackend::PreferGpu);
        assert!(matches!(
            result,
            Ok(ExportRender::Cpu {
                gpu_error: Some(_),
                ..
            })
        ));
        assert!(reported.is_some_and(|reason| reason.contains(reason_word)));

        let (result, _) = render(ExportBackend::RequireGpu);
        assert!(matches!(result, Err(ExportRenderError::GpuRequired(_))));
    }

    /// A gain-map export takes the same route: a CPU-only stage renders the CPU reference and
    /// reports why, and a GPU-required export fails instead.
    #[test]
    fn a_gain_map_export_with_a_cpu_only_stage_falls_back_to_the_cpu() {
        let frame = synthetic_frame(Orientation::Normal);
        let mut recipe = EditRecipe::default();
        recipe.presence.clarity = 0.5;
        let render = |backend| {
            let mut fallback = None;
            let result = FallbackExporter::default().render_gain_map(
                backend,
                &CpuPipeline::default(),
                &frame,
                &recipe,
                RenderOptions::default(),
                DitherMode::None,
                OutputSize::Original,
                ExportColorSpace::DisplayP3,
                2.0,
                |reason| fallback = Some(reason.to_owned()),
            );
            (result, fallback)
        };

        let (result, reported) = render(ExportBackend::PreferGpu);
        let Ok(GainMapRender::Cpu {
            result,
            gpu_error: Some(_),
        }) = result
        else {
            panic!("a CPU-only stage must render the CPU reference");
        };
        assert_eq!(
            (result.image.base.width(), result.image.gain_map.width()),
            (frame.info.width, frame.info.width.div_ceil(2))
        );
        assert!(reported.is_some_and(|reason| reason.contains("clarity")));

        let (result, _) = render(ExportBackend::RequireGpu);
        assert!(matches!(result, Err(ExportRenderError::GpuRequired(_))));
    }

    /// An export that does not fit the GPU budget (here 48 MP with the detail stage, see #30)
    /// renders on the CPU and keeps the device, so the next export does not create a new one.
    #[test]
    #[ignore = "requires a hardware GPU; renders a 48 MP detail export on the CPU after the GPU refuses it"]
    fn hardware_an_export_over_budget_falls_back_and_keeps_the_device() {
        let _guard = crate::preview::test_support::gpu_test_guard();
        let frame = crate::masks::test_recipes::colored_frame(8000, 6000, Orientation::Normal);
        let mut recipe = EditRecipe::default();
        recipe.noise_reduction.chroma = 0.5;
        recipe.capture_sharpening.enabled = true;
        let mut exporter = FallbackExporter::default();
        let result = exporter
            .render(
                ExportBackend::PreferGpu,
                &CpuPipeline::default(),
                &frame,
                &recipe,
                RenderOptions::default(),
                OutputBitDepth::Eight,
                DitherMode::None,
                OutputSize::LongEdge { pixels: 512 },
                None,
                ExportColorSpace::Srgb,
                |_| {},
            )
            .expect("CPU fallback export");
        let ExportRender::Cpu {
            gpu_error: Some(reason),
            ..
        } = result
        else {
            panic!("48 MP with the detail stage should not fit the GPU budget");
        };
        assert!(reason.contains("does not fit"), "{reason}");
        assert!(
            matches!(exporter.gpu, Some(Ok(_))),
            "an over-budget export must keep the device"
        );
    }

    #[test]
    fn render_with_upscale_scales_dimensions_and_honors_cancellation() {
        use std::sync::atomic::{AtomicBool, Ordering};

        use rohditor_neural::{
            ModelId, NeuralError, PACKAGE_CONTRACT_VERSION, TileRunner, TileTensor, UpscaleFactor,
        };

        struct DoubleRunner;
        impl TileRunner for DoubleRunner {
            fn run_tile(&self, input: &TileTensor) -> Result<TileTensor, NeuralError> {
                let (in_h, in_w) = (input.height(), input.width());
                let (out_h, out_w) = (in_h * 2, in_w * 2);
                let mut data = vec![0.0_f32; 3 * out_h * out_w];
                let plane = out_h * out_w;
                for c in 0..3 {
                    let src = input.plane(c);
                    let dst = &mut data[c * plane..(c + 1) * plane];
                    for sy in 0..in_h {
                        for sx in 0..in_w {
                            let v = src[sy * in_w + sx];
                            for dy in 0..2 {
                                for dx in 0..2 {
                                    dst[(sy * 2 + dy) * out_w + sx * 2 + dx] = v;
                                }
                            }
                        }
                    }
                }
                TileTensor::new(3, out_h, out_w, data)
            }
        }

        let upscaler = Upscaler::new(
            Box::new(DoubleRunner),
            ModelId {
                contract_version: PACKAGE_CONTRACT_VERSION,
                sha256: [7; 32],
            },
            UpscaleFactor::X2,
            48,
        )
        .expect("upscaler");
        let frame = synthetic_frame(Orientation::Normal);
        let (expected_w, expected_h) = (frame.info.width * 2, frame.info.height * 2);
        let mut upscaled_callback = false;
        let rendered = FallbackExporter::default()
            .render_with_upscale(
                ExportBackend::Cpu,
                &CpuPipeline::default(),
                &frame,
                &EditRecipe::default(),
                RenderOptions::default(),
                OutputBitDepth::Eight,
                DitherMode::None,
                OutputSize::Original,
                None,
                ExportColorSpace::DisplayP3,
                Some(&upscaler),
                &|| false,
                |_| {},
                || upscaled_callback = true,
            )
            .expect("upscaled export");
        assert!(upscaled_callback);
        let image = rendered.into_image();
        assert_eq!((image.width(), image.height()), (expected_w, expected_h));
        assert_eq!(
            image.color_space(),
            rohditor_image::DisplayColorSpace::DISPLAY_P3
        );

        let cancel = AtomicBool::new(true);
        let err = FallbackExporter::default().render_with_upscale(
            ExportBackend::Cpu,
            &CpuPipeline::default(),
            &frame,
            &EditRecipe::default(),
            RenderOptions::default(),
            OutputBitDepth::Eight,
            DitherMode::None,
            OutputSize::Original,
            None,
            ExportColorSpace::Srgb,
            Some(&upscaler),
            &|| cancel.load(Ordering::Relaxed),
            |_| {},
            || {},
        );
        assert!(matches!(
            err,
            Err(ExportRenderError::Cpu(PipelineError::Cancelled))
        ));
    }
}
