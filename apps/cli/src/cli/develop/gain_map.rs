//! `develop` to an HDR gain-map JPEG. CPU only until the GPU export path renders the HDR
//! rendition too (#109).

use std::path::Path;
use std::time::{Duration, Instant};

use anyhow::{Context, Result};
use rohditor_core::{CpuPipeline, ExportSettings, RenderOptions, export_gain_map_image};
use rohditor_edit::EditRecipe;
use rohditor_raw::RawFrame;

use super::report::{bytes_to_mib, format_quality, format_stage_timings};
use crate::cli::output::write_stdout;

#[allow(clippy::too_many_arguments)]
pub(super) fn develop_gain_map(
    pipeline: &CpuPipeline,
    frame: &RawFrame,
    recipe: &EditRecipe,
    options: RenderOptions,
    settings: ExportSettings,
    headroom_stops: u8,
    output: &Path,
    decode_time: Duration,
) -> Result<()> {
    let result = pipeline
        .render_gain_map_export(
            frame,
            recipe,
            options,
            settings.dithering,
            settings.size,
            settings.color_space,
            f32::from(headroom_stops),
        )
        .context("could not render the gain-map export")?;
    let encode_started = Instant::now();
    let report = export_gain_map_image(output, &result.image, &frame.info, settings)
        .with_context(|| format!("could not export developed image to {}", output.display()))?;
    let encode_time = encode_started.elapsed();
    write_stdout(&format!(
        "Developed {}x{} {} {}{} to {} ({} bytes, {})\nGain map: {}x{}, rendered in {:?} (HDR rendition total {:?})\nSDR base: {}\nEstimated CPU buffer peak of one render: {} MiB",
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
        result.image.gain_map.width(),
        result.image.gain_map.height(),
        result.gain_map_time,
        result.hdr_timings.total,
        format_stage_timings(decode_time, result.timings, encode_time),
        bytes_to_mib(result.memory.estimated_peak_bytes),
    ))
}
