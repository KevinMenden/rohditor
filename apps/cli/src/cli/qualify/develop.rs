//! Develop each file with its default recipe and write the images for visual
//! review: the develop and the camera's own JPEG side by side.

use std::path::Path;
use std::time::Instant;

use anyhow::{Context, Result};
use rohditor_core::{
    ClipStats, CollisionPolicy, CpuPipeline, DitherMode, ExportColorSpace, ExportFormat,
    ExportImage, ExportMetadataPolicy, ExportSettings, OutputBitDepth, OutputSize, RenderOptions,
    export_image,
};
use rohditor_edit::EditRecipe;
use rohditor_image::DisplayRgbImage;
use rohditor_raw::RawFrame;

use super::report::Check;
use super::sensor::ChannelPeak;
use crate::cli::output::milliseconds;

/// Long edge of the review images: large enough to judge color, demosaic
/// artifacts and highlight handling, small enough to page through.
const REVIEW_LONG_EDGE: u32 = 2048;

/// What developing one file produced.
pub(super) struct Developed {
    pub(super) check: Check,
    pub(super) highlight_stats: ClipStats,
    /// Upright output dimensions.
    pub(super) dimensions: (usize, usize),
    pub(super) image_name: String,
}

/// Develop `frame` at full resolution, reduced to the review size, and write
/// it as `<stem>--develop.jpg`.
pub(super) fn develop(
    pipeline: &CpuPipeline,
    frame: &RawFrame,
    recipe: &EditRecipe,
    output: &Path,
    stem: &str,
    force: bool,
) -> Result<Developed> {
    let started = Instant::now();
    let size = OutputSize::LongEdge {
        pixels: REVIEW_LONG_EDGE,
    };
    let rendered = pipeline.render_export(
        frame,
        recipe,
        RenderOptions::default(),
        OutputBitDepth::Eight,
        DitherMode::None,
        size,
        None,
        ExportColorSpace::Srgb,
    )?;
    let elapsed = started.elapsed();
    let ExportImage::Rgb8(image) = &rendered.image else {
        unreachable!("an 8-bit export is RGB8");
    };
    let dimensions = (image.width(), image.height());
    let image_name = format!("{stem}--develop.jpg");
    write_jpeg(&output.join(&image_name), &rendered.image, frame, force)?;
    Ok(Developed {
        check: Check::pass(
            "develop",
            format!(
                "default recipe in {:.0} ms, estimated peak {} MB",
                milliseconds(elapsed),
                rendered.memory.estimated_peak_bytes / 1_000_000
            ),
        ),
        highlight_stats: rendered.highlight_stats,
        dimensions,
        image_name,
    })
}

/// Write the upright camera JPEG as `<stem>--camera.jpg`.
pub(super) fn write_camera_image(
    camera: &DisplayRgbImage<u8>,
    frame: &RawFrame,
    output: &Path,
    stem: &str,
    force: bool,
) -> Result<String> {
    let name = format!("{stem}--camera.jpg");
    write_jpeg(
        &output.join(&name),
        &ExportImage::Rgb8(camera.clone()),
        frame,
        force,
    )?;
    Ok(name)
}

fn write_jpeg(path: &Path, image: &ExportImage, frame: &RawFrame, force: bool) -> Result<()> {
    let settings = ExportSettings {
        format: ExportFormat::Jpeg { quality: 92 },
        dithering: DitherMode::None,
        metadata: ExportMetadataPolicy::None,
        descriptive_metadata: false,
        collision: CollisionPolicy::overwrite_if(force),
        size: OutputSize::Original,
        sharpening: None,
        color_space: ExportColorSpace::Srgb,
        upscale: None,
    };
    export_image(path, image, &frame.info, &settings)
        .with_context(|| format!("could not write {}", path.display()))?;
    Ok(())
}

/// Highlight handling must find the clipping the sensor check measured: a
/// channel that clips but has no affected sites is not detected at all.
pub(super) fn highlights(stats: ClipStats, peaks: Option<[ChannelPeak; 3]>) -> Check {
    let detail = format!(
        "{} sites affected (red {}, green {}, blue {}), {} changed",
        stats.affected_sites,
        stats.affected_by_channel[0],
        stats.affected_by_channel[1],
        stats.affected_by_channel[2],
        stats.changed_sites
    );
    let undetected: Vec<&str> = ["red", "green", "blue"]
        .into_iter()
        .enumerate()
        .filter(|(channel, _)| {
            peaks.is_some_and(|peaks| peaks[*channel].is_clipped())
                && stats.affected_by_channel[*channel] == 0
        })
        .map(|(_, name)| name)
        .collect();
    if undetected.is_empty() {
        Check::pass("highlights", detail)
    } else {
        Check::fail(
            "highlights",
            format!(
                "{detail}: {} clip but are not detected",
                undetected.join(" and ")
            ),
        )
    }
}
