//! `develop` to an HDR gain-map JPEG, on the GPU or the CPU like every other export.

use std::path::Path;
use std::time::{Duration, Instant};

use anyhow::{Context, Result};
use rohditor_core::{CpuPipeline, ExportSettings, RenderOptions, export_gain_map_image};
use rohditor_edit::EditRecipe;
use rohditor_gpu::{ExportBackend, FallbackExporter, GainMapRender};
use rohditor_raw::RawFrame;

use super::report::{bytes_to_mib, format_quality, format_stage_timings};
use crate::cli::output::write_stdout;

#[allow(clippy::too_many_arguments)]
pub(super) fn develop_gain_map(
    backend: ExportBackend,
    pipeline: &CpuPipeline,
    frame: &RawFrame,
    recipe: &EditRecipe,
    options: RenderOptions,
    settings: ExportSettings,
    headroom_stops: u8,
    output: &Path,
    decode_time: Duration,
) -> Result<()> {
    let rendered = FallbackExporter::default()
        .render_gain_map(
            backend,
            pipeline,
            frame,
            recipe,
            options,
            settings.dithering,
            settings.size,
            settings.color_space,
            f32::from(headroom_stops),
            |error| eprintln!("GPU export unavailable; using CPU: {error}"),
        )
        .context("could not render the gain-map export")?;
    let encode_started = Instant::now();
    let image = match &rendered {
        GainMapRender::Gpu { result, .. } => &result.image,
        GainMapRender::Cpu { result, .. } => &result.image,
    };
    let report = export_gain_map_image(output, image, &frame.info, settings)
        .with_context(|| format!("could not export developed image to {}", output.display()))?;
    let encode_time = encode_started.elapsed();
    write_stdout(&format!(
        "Developed {}x{} {} {}{} to {} ({} bytes, {})\nGain map: {}x{}\n{}",
        report.width,
        report.height,
        settings.color_space.description(),
        settings.format.description(),
        format_quality(settings.format),
        output.display(),
        report.bytes_written,
        if report.metadata_embedded {
            "safe EXIF"
        } else {
            "no EXIF"
        },
        image.gain_map.width(),
        image.gain_map.height(),
        processor_report(&rendered, decode_time, encode_time),
    ))
}

/// The processor that rendered the export, and what each step cost.
fn processor_report(
    rendered: &GainMapRender,
    decode_time: Duration,
    encode_time: Duration,
) -> String {
    match rendered {
        GainMapRender::Gpu {
            result,
            capabilities,
        } => format!(
            "Color processor: GPU, {} ({}, {} {})\nSensor processor: {}\nRAW decode: {:?}; Full-quality preparation: {:?}; SDR base color and readback: {:?}; HDR rendition color and f32 readback: {:?}; gain map: {:?}; encoding: {:?}\nGPU allocation estimate: {} MiB; CPU buffer estimate: {} MiB; read back {} bytes",
            capabilities.adapter_name,
            capabilities.backend,
            capabilities.driver,
            capabilities.driver_info,
            if result.base.sensor_gpu { "GPU" } else { "CPU" },
            decode_time,
            result.base.preparation,
            result.base.color_and_readback_time,
            result.hdr.color_and_readback_time,
            result.gain_map_time,
            encode_time,
            result
                .base
                .estimated_gpu_bytes
                .max(result.hdr.estimated_gpu_bytes)
                / (1024 * 1024),
            result.estimated_cpu_bytes / (1024 * 1024),
            result.base.readback_bytes + result.hdr.readback_bytes,
        ),
        GainMapRender::Cpu { result, gpu_error } => format!(
            "Color processor: CPU{}\nGain map rendered in {:?} (HDR rendition total {:?})\nSDR base: {}\nEstimated CPU buffer peak: {} MiB",
            gpu_error
                .as_ref()
                .map(|error| format!(", GPU unavailable: {error}"))
                .unwrap_or_default(),
            result.gain_map_time,
            result.hdr_timings.total,
            format_stage_timings(decode_time, result.timings, encode_time),
            bytes_to_mib(result.memory.estimated_peak_bytes),
        ),
    }
}
