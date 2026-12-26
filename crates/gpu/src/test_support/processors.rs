//! The processors of one test device, and the sources they develop from a raw frame.

use rohditor_core::{CancellationToken, CpuPipeline, PreviewOptions, local_detail_variants};
use rohditor_edit::EditRecipe;
use rohditor_raw::RawFrame;

use crate::{GpuExportProcessor, GpuPreviewProcessor, GpuSensorProcessor, GpuSpatialProcessor};

/// The processors of a device, as the engine (preview) and an export worker hold them.
pub(crate) struct Processors {
    pub(crate) export: GpuExportProcessor,
    pub(crate) sensor: GpuSensorProcessor,
    pub(crate) spatial: GpuSpatialProcessor,
    pub(crate) preview: GpuPreviewProcessor,
}

pub(crate) fn processors() -> Processors {
    let adapter = crate::request_hardware_adapter().expect("GPU adapter");
    let (device, queue) = pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor {
        required_limits: wgpu::Limits::default().using_resolution(adapter.limits()),
        ..Default::default()
    }))
    .expect("device");
    let format = wgpu::TextureFormat::Rgba8Unorm;
    Processors {
        export: GpuExportProcessor::new(&adapter, &device, &queue).expect("export"),
        sensor: GpuSensorProcessor::new(&adapter, &device, &queue).expect("sensor"),
        spatial: GpuSpatialProcessor::new(&device, &queue).expect("spatial"),
        preview: GpuPreviewProcessor::new(&adapter, &device, &queue, format).expect("preview"),
    }
}

impl Processors {
    /// The fit preview source of `recipe`, with a copy per local detail setting.
    pub(crate) fn fit_source(
        &mut self,
        frame: &RawFrame,
        recipe: &EditRecipe,
        options: PreviewOptions,
    ) -> crate::GpuPreviewSource {
        let mut noise = crate::GpuSensorNoise::default();
        let mut develop = |recipe: &EditRecipe| {
            let (cpu, token) = (CpuPipeline::default(), CancellationToken::new());
            let (developed, _) = (self.sensor)
                .develop(&cpu, frame, recipe, options, &mut noise, &token)
                .expect("sensor");
            let description = developed.initial_description().clone();
            let (preview, mut metrics) = (self.spatial)
                .reduce_preview(developed.captured(), description, &token)
                .expect("reduction");
            (self.spatial)
                .retouch_preview(preview, recipe, &mut metrics, &token)
                .expect("retouch")
        };
        let base = develop(recipe);
        let copies = local_detail_variants(recipe)
            .into_iter()
            .map(|settings| develop(&recipe.with_detail_settings(settings)))
            .collect();
        let source = base.with_detail_copies(copies).expect("copies of the base");
        (self.preview)
            .adopt_spatial_preview(source, recipe)
            .expect("fit source")
    }
}
