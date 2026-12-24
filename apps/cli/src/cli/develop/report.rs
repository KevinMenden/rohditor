//! Text formatting for the `develop` summary.

use std::path::Path;
use std::time::Duration;

use rohditor_core::{
    ExportFormat, ExportRenderResult, ExportReport, ExportSettings, HighlightDiagnostics,
    OutputPolicy, StageTimings,
};
use rohditor_edit::{EditRecipe, LensProfileSelection, OpticsAdjustments};
use rohditor_gpu::{GpuCapabilities, GpuExportResult};

use super::DevelopArguments;

/// The written file every summary starts from, and how long decoding and encoding took.
pub(super) struct Written<'a> {
    pub(super) output: &'a Path,
    pub(super) settings: &'a ExportSettings,
    pub(super) report: &'a ExportReport,
    pub(super) decode_time: Duration,
    pub(super) encode_time: Duration,
}

/// The summary of a GPU export: device, per-phase timings, capture tiling and memory.
pub(super) fn gpu_report(
    written: &Written<'_>,
    capabilities: &GpuCapabilities,
    result: &GpuExportResult,
) -> String {
    let Written {
        output,
        settings,
        report,
        decode_time,
        encode_time,
    } = written;
    format!(
        "Developed {}x{} {}-bit {} {} to {} ({} bytes)\nColor processor: GPU, {} ({}, {} {})\nSensor processor: {}\nRAW decode: {:?}; Full-quality preparation: {:?}; GPU upload: {:?}; color and readback: {:?}; encoding: {:?}\nGPU capture: {} tiles of {} pixels, halo {}, compute/wait {:?}, upload {:?}, readback {:?}\nGPU allocation estimate: {} MiB; CPU buffer estimate: {} MiB; uploaded {} bytes; read back {} bytes in {} submissions\nOutput gamut pixel counts: unavailable on GPU",
        report.width,
        report.height,
        report.bit_depth.bits(),
        settings.color_space.description(),
        settings.format.description(),
        output.display(),
        report.bytes_written,
        capabilities.adapter_name,
        capabilities.backend,
        capabilities.driver,
        capabilities.driver_info,
        if result.sensor_gpu { "GPU" } else { "CPU" },
        decode_time,
        result.preparation,
        result.upload_time,
        result.color_and_readback_time,
        encode_time,
        result.capture.tiles,
        result.capture.tile_edge,
        result.capture.halo,
        result.capture.compute_and_wait,
        result.capture.upload,
        result.capture.readback,
        result.estimated_gpu_bytes / (1024 * 1024),
        result.estimated_cpu_bytes / (1024 * 1024),
        result.uploaded_bytes,
        result.readback_bytes,
        result.submissions,
    )
}

/// The summary of a CPU export: rendering and gamut policy, gamut pixel counts, stage timings,
/// highlight and optics diagnostics, and the buffer peak.
pub(super) fn cpu_report(
    written: &Written<'_>,
    arguments: &DevelopArguments,
    recipe: &EditRecipe,
    result: &ExportRenderResult,
) -> String {
    let Written {
        output,
        settings,
        report,
        decode_time,
        encode_time,
    } = written;
    let output_policy = OutputPolicy::from(arguments.output_gamut);
    format!(
        "Developed {}x{} {}-bit {} {}{} with {} demosaic to {} ({} bytes, {})\nRendering profile: {}{}\nOutput gamut policy: {}{}\nOutput gamut pixels: {} in gamut, {} compressed, {} limited, {} clipped fallback, {} invalid\n{}\n{}\n{}\nEstimated CPU buffer peak: {} MiB",
        report.width,
        report.height,
        report.bit_depth.bits(),
        settings.color_space.description(),
        settings.format.description(),
        format_quality(&settings.format),
        arguments.demosaic.label(),
        output.display(),
        report.bytes_written,
        if report.metadata_embedded {
            "safe EXIF"
        } else {
            "no EXIF"
        },
        recipe.rendering.profile.display_name(),
        recipe
            .rendering
            .profile
            .process_version()
            .map_or_else(String::new, |version| format!(" v{version}")),
        output_policy.display_name(),
        output_policy
            .algorithm_version()
            .map_or_else(String::new, |version| format!(" v{version}")),
        result.output_gamut_diagnostics.in_gamut_pixels,
        result.output_gamut_diagnostics.compressed_pixels,
        result.output_gamut_diagnostics.limited_pixels,
        result.output_gamut_diagnostics.clipped_fallback_pixels,
        result.output_gamut_diagnostics.invalid_pixels,
        format_stage_timings(*decode_time, result.timings, *encode_time),
        format_highlight_report(result.highlight_diagnostics),
        format_detail_report(recipe, result),
        bytes_to_mib(result.memory.estimated_peak_bytes),
    )
}

/// What highlight reconstruction found and changed.
fn format_highlight_report(diagnostics: HighlightDiagnostics) -> String {
    match diagnostics {
        HighlightDiagnostics::Off => "Highlight reconstruction: off".to_owned(),
        HighlightDiagnostics::Clip(stats) => format!(
            "Highlight Clip: {} affected, {} changed, {} nominally over-white (R {}, G {}, B {})",
            stats.affected_sites,
            stats.changed_sites,
            stats.nominal_over_white_sites,
            stats.affected_by_channel[0],
            stats.affected_by_channel[1],
            stats.affected_by_channel[2],
        ),
        HighlightDiagnostics::Opposed(stats) => format!(
            "Highlight Opposed: {} suspected, {} reconstructed, {} changed, {} fallback, {} fully unsupported, {} neutralised (R {}, G {}, B {})",
            stats.suspected_clipped_sites,
            stats.reconstructed_sites,
            stats.changed_sites,
            stats.fallback_sites,
            stats.fully_unsupported_sites,
            stats.neutralised_sites,
            stats.suspected_by_channel[0],
            stats.suspected_by_channel[1],
            stats.suspected_by_channel[2],
        ),
    }
}

/// Lens correction, then the settings and algorithm versions of the detail stages.
fn format_detail_report(recipe: &EditRecipe, result: &ExportRenderResult) -> String {
    format!(
        "{}\nFalse color: {:?} (algorithm v{})\nDefringe: {:?} (algorithm v{})\nNoise reduction: {:?} (algorithm v{})\nCapture sharpening: {:?} (algorithm v{}, {} iterations)",
        format_optics_report(&recipe.optics, result.optics_provenance.as_ref()),
        recipe.false_color,
        rohditor_core::FALSE_COLOR_ALGORITHM_VERSION,
        recipe.defringe,
        rohditor_core::DEFRINGE_ALGORITHM_VERSION,
        recipe.noise_reduction,
        rohditor_core::NOISE_REDUCTION_ALGORITHM_VERSION,
        recipe.capture_sharpening,
        rohditor_core::CAPTURE_SHARPENING_ALGORITHM_VERSION,
        rohditor_core::CAPTURE_SHARPENING_ITERATIONS
    )
}

pub(super) fn format_optics_report(
    adjustments: &OpticsAdjustments,
    provenance: Option<&rohditor_core::OpticsProvenance>,
) -> String {
    let Some(provenance) = provenance else {
        return "Lens correction: off".to_owned();
    };
    format!(
        "Lens profile: {} [{}] ({})\nOptics components: requested {} applied {}\nOptics database: {} {} (fingerprint {:016x})\nOptics fallback distance: {}\nOptics correction scale: {:.6}",
        provenance.profile.lens,
        provenance.profile.id,
        match adjustments.profile {
            LensProfileSelection::Automatic => "automatic",
            LensProfileSelection::Embedded => "embedded",
            LensProfileSelection::Lensfun { .. } => "explicit",
            LensProfileSelection::Off => "off",
        },
        format_components(provenance.requested),
        format_components(provenance.applied),
        provenance.database.source,
        provenance.database.snapshot,
        provenance.database.fingerprint,
        if provenance.used_infinity_distance_fallback {
            "1000 m (infinity fallback)"
        } else {
            "capture distance"
        },
        provenance.scale,
    )
}

fn format_components(components: rohditor_core::CorrectionComponents) -> String {
    format!(
        "distortion={}, vignetting={}, tca={}",
        components.distortion, components.vignetting, components.chromatic_aberration
    )
}

pub(super) fn format_quality(format: &ExportFormat) -> String {
    match format {
        ExportFormat::Jpeg { quality } => format!(" (quality {quality})"),
        ExportFormat::GainMapJpeg {
            quality,
            headroom_stops,
        } => format!(" (quality {quality}, {headroom_stops} stops of headroom)"),
        ExportFormat::Png { .. } | ExportFormat::Tiff { .. } | ExportFormat::Plugin(_) => {
            String::new()
        }
    }
}

pub(super) fn format_stage_timings(
    decode: Duration,
    timings: StageTimings,
    encode: Duration,
) -> String {
    format!(
        "CPU stages: decode {:.1} ms, metadata {:.1} ms, normalize {:.1} ms, highlight processing {:.1} ms, demosaic {:.1} ms, false color {:.1} ms, chroma NR {:.1} ms, luminance NR {:.1} ms, capture sharpening {:.1} ms, optics {:.1} ms, defringe {:.1} ms, area resize {:.1} ms, color {:.1} ms, adjustments {:.1} ms, output {:.1} ms, pipeline total {:.1} ms, export encode/commit {:.1} ms",
        decode.as_secs_f64() * 1_000.0,
        timings.metadata.as_secs_f64() * 1_000.0,
        timings.normalization.as_secs_f64() * 1_000.0,
        timings.highlight_processing.as_secs_f64() * 1_000.0,
        timings.demosaic.as_secs_f64() * 1_000.0,
        timings.false_color.as_secs_f64() * 1_000.0,
        timings.chroma_noise_reduction.as_secs_f64() * 1_000.0,
        timings.luminance_noise_reduction.as_secs_f64() * 1_000.0,
        timings.capture_sharpening.as_secs_f64() * 1_000.0,
        timings.optics.as_secs_f64() * 1_000.0,
        timings.defringe.as_secs_f64() * 1_000.0,
        timings.resampling.as_secs_f64() * 1_000.0,
        timings.color_conversion.as_secs_f64() * 1_000.0,
        timings.adjustments.as_secs_f64() * 1_000.0,
        timings.output_conversion.as_secs_f64() * 1_000.0,
        timings.total.as_secs_f64() * 1_000.0,
        encode.as_secs_f64() * 1_000.0,
    )
}

pub(super) fn bytes_to_mib(bytes: usize) -> usize {
    bytes.div_ceil(1024 * 1024)
}
