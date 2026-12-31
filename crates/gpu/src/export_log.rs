//! What an export logs about its render: how long each stage took, on which processor.

use rohditor_core::{ExportRenderResult, GainMapRenderResult};
use tracing::info;

use crate::{ExportRender, GainMapRender, GpuCapabilities, GpuExportResult};

/// Log the stages of a finished render, up to its pixels: no upscaling and no encoding.
pub(crate) fn log_render(rendered: &ExportRender) {
    match rendered {
        ExportRender::Gpu {
            result,
            capabilities,
        } => {
            log_device(capabilities);
            log_gpu_pass(result, "GPU export color processing complete");
        }
        ExportRender::Cpu {
            result: ExportRenderResult { timings, .. },
            ..
        } => info!(stages = ?timings, "CPU export render complete"),
    }
}

/// [`log_render`] for the two renditions of a gain-map export and the map between them.
pub(crate) fn log_gain_map_render(rendered: &GainMapRender) {
    match rendered {
        GainMapRender::Gpu {
            result,
            capabilities,
        } => {
            log_device(capabilities);
            // Both passes start from one developed source, so they repeat its preparation times.
            log_gpu_pass(&result.base, "GPU export SDR base complete");
            log_gpu_pass(&result.hdr, "GPU export HDR rendition complete");
            info!(
                gain_map_ms = result.gain_map_time.as_millis(),
                "gain map complete"
            );
        }
        GainMapRender::Cpu {
            result:
                GainMapRenderResult {
                    timings,
                    hdr_timings,
                    gain_map_time,
                    ..
                },
            ..
        } => info!(
            base_stages = ?timings,
            hdr_stages = ?hdr_timings,
            gain_map_ms = gain_map_time.as_millis(),
            "CPU gain-map export render complete"
        ),
    }
}

fn log_device(capabilities: &GpuCapabilities) {
    info!(adapter = %capabilities.adapter_name, driver = %capabilities.driver_info, "GPU export device");
}

fn log_gpu_pass<I>(result: &GpuExportResult<I>, message: &str) {
    info!(
        sensor_backend = if result.sensor_gpu { "GPU" } else { "CPU" },
        preparation = ?result.preparation,
        upload_ms = result.upload_time.as_millis(),
        color_readback_ms = result.color_and_readback_time.as_millis(),
        gpu_bytes = result.estimated_gpu_bytes,
        combined_gpu_reserved_bytes = result.combined_gpu_reservations.current_bytes,
        combined_gpu_peak_reserved_bytes = result.combined_gpu_reservations.peak_bytes,
        bands = result.submissions,
        "{message}"
    );
}
