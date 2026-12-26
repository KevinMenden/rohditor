//! `qualify-format`: run the RAW format qualification checklist
//! (`crates/raw/QUALIFICATION.md`) over a set of files.
//!
//! Every file gets one row of automatic checks, and its default develop and
//! camera JPEG are written next to the report for the visual review the
//! checklist asks for. The command fails when any file fails a check.

mod color;
mod develop;
mod metadata;
mod report;
mod sensor;

use std::fs;
use std::path::{Path, PathBuf};
use std::time::Instant;

use anyhow::{Context, Result, bail};
use rohditor_core::{
    CancellationToken, CpuPipeline, OpticsService, SensorLayout, decode_camera_preview,
    default_recipe, match_camera_look, write_output_bytes,
};
use rohditor_raw::{RawDecoder, RawError, RawFrame, RawlerDecoder};

use super::output::{milliseconds, write_stdout};
use report::{Check, FileReport, QualificationReport, Status};

/// Shared, per-run state for qualifying one file after another.
struct Qualifier<'a> {
    decoder: RawlerDecoder,
    pipeline: CpuPipeline,
    optics: OpticsService,
    output: &'a Path,
    force: bool,
}

pub(super) fn qualify_format(files: &[PathBuf], output: &Path, force: bool) -> Result<()> {
    fs::create_dir_all(output)
        .with_context(|| format!("could not create output directory {}", output.display()))?;
    let markdown_path = output.join("report.md");
    let json_path = output.join("report.json");
    if !force && (markdown_path.exists() || json_path.exists()) {
        bail!(
            "a report already exists in {}; pass --force to replace it",
            output.display()
        );
    }
    let qualifier = Qualifier {
        decoder: RawlerDecoder::default(),
        pipeline: CpuPipeline::default(),
        optics: OpticsService::load_bundled().context("could not load the Lensfun database")?,
        output,
        force,
    };

    let mut reports = Vec::new();
    for file in files {
        let report = qualifier.file(file);
        eprintln!("{}: {:?}", report.file, report.worst());
        reports.push(report);
    }
    let report = QualificationReport {
        schema_version: 1,
        pipeline_version: env!("CARGO_PKG_VERSION"),
        files: reports,
    };

    let markdown = report.markdown();
    write_output_bytes(&markdown_path, markdown.as_bytes(), force)
        .with_context(|| format!("could not write {}", markdown_path.display()))?;
    let json = serde_json::to_vec_pretty(&report).context("could not encode the report")?;
    write_output_bytes(&json_path, &json, force)
        .with_context(|| format!("could not write {}", json_path.display()))?;

    let failed = report.count(Status::Fail);
    write_stdout(&format!(
        "{} file(s): {} pass, {} warn, {failed} fail. Report: {}",
        report.files.len(),
        report.count(Status::Pass),
        report.count(Status::Warn),
        markdown_path.display()
    ))?;
    if failed > 0 {
        bail!("{failed} file(s) failed qualification");
    }
    Ok(())
}

impl Qualifier<'_> {
    /// Run every check on one file. Failures are recorded in the report rather
    /// than returned, so one broken file does not hide the others.
    fn file(&self, file: &Path) -> FileReport {
        let name = file.file_name().map_or_else(
            || file.display().to_string(),
            |name| name.to_string_lossy().into_owned(),
        );
        let mut report = FileReport {
            file: name,
            camera: None,
            format: None,
            compression: None,
            checks: Vec::new(),
            images: Vec::new(),
        };
        let started = Instant::now();
        let frame = match self.decoder.decode(file) {
            Ok(frame) => frame,
            // A clear refusal is the expected outcome for variants a
            // format does not support (sRAW, pixel shift, unknown bodies,
            // floating-point DNGs); check that the refused files are the ones
            // meant to be.
            Err(error @ (RawError::Unsupported { .. } | RawError::UnsupportedPixelData { .. })) => {
                report
                    .checks
                    .push(Check::warn("decode", format!("refused: {error}")));
                return report;
            }
            Err(error) => {
                report.checks.push(Check::fail("decode", error.to_string()));
                return report;
            }
        };
        let info = &frame.info;
        report.camera = Some(format!("{} {}", info.clean_make, info.clean_model));
        report.format = Some(info.format.clone());
        report.compression.clone_from(&info.compression);
        report.checks.push(Check::pass(
            "decode",
            format!(
                "{} samples in {:.0} ms",
                frame.mosaic.len(),
                milliseconds(started.elapsed())
            ),
        ));
        if let Err(error) = self.develop_checks(file, &frame, &mut report) {
            report
                .checks
                .push(Check::fail("develop", format!("{error:#}")));
        }
        report
    }

    /// The checks after decoding, in checklist order.
    fn develop_checks(&self, file: &Path, frame: &RawFrame, report: &mut FileReport) -> Result<()> {
        let info = &frame.info;
        let checks = &mut report.checks;
        let (layout_check, layout) = sensor::layout(frame);
        checks.push(layout_check);
        let peaks = layout
            .as_ref()
            .map(|layout| sensor::channel_peaks(frame, layout));
        checks.push(sensor::levels(
            &info.black_levels.values,
            &info.white_levels,
            peaks,
        ));
        if let Some(peaks) = peaks {
            checks.push(sensor::saturation(peaks));
        }

        let resolved = color::resolve(info);
        match &resolved {
            Ok(resolved) => {
                checks.push(color::matrix(info, resolved));
                checks.push(color::white_balance(resolved));
            }
            Err(check) => checks.push(check.clone()),
        }

        // The default recipe the desktop app opens the photo with, including
        // the camera look fitted to the embedded JPEG.
        let mut recipe = default_recipe(
            resolved
                .as_ref()
                .ok()
                .and_then(|resolved| resolved.as_shot_coordinates),
        );
        let preview = self.decoder.embedded_preview(file).ok().flatten();
        let camera = preview
            .as_ref()
            .and_then(|preview| decode_camera_preview(preview, info.orientation).ok());
        let look = preview.as_ref().and_then(|preview| {
            match_camera_look(
                &self.pipeline,
                frame,
                preview,
                &recipe.color.camera_profile,
                &CancellationToken::new(),
            )
            .ok()
        });
        if let Some(look) = &look {
            look.store_in(&mut recipe.rendering);
        }
        let stem = Path::new(&report.file).file_stem().map_or_else(
            || report.file.clone(),
            |stem| stem.to_string_lossy().into_owned(),
        );

        match &camera {
            Some(camera) if metadata::is_thumbnail(camera) => checks.push(Check::warn(
                "camera match",
                "the embedded preview is only a thumbnail; compare the develop by eye",
            )),
            Some(camera) => {
                checks.push(color::camera_match(
                    &self.pipeline,
                    frame,
                    &recipe,
                    look.as_ref(),
                    camera,
                ));
            }
            None => checks.push(Check::warn(
                "camera match",
                "no embedded JPEG to compare with",
            )),
        }

        let developed = develop::develop(
            &self.pipeline,
            frame,
            &recipe,
            self.output,
            &stem,
            self.force,
        )?;
        checks.push(match layout {
            Some(SensorLayout::Linear(_)) => Check::pass(
                "highlights",
                "linear data: clipped at white, no highlight handling",
            ),
            _ => develop::highlights(developed.highlight_stats, peaks),
        });
        checks.push(metadata::optics(&self.optics, info));
        checks.push(metadata::orientation(info));
        checks.push(metadata::preview(
            camera.as_ref(),
            Some(developed.dimensions),
        ));
        checks.push(metadata::capture(info));
        checks.push(developed.check);
        report.images.push(developed.image_name);
        if let Some(camera) = &camera {
            report.images.push(develop::write_camera_image(
                camera,
                frame,
                self.output,
                &stem,
                self.force,
            )?);
        }
        Ok(())
    }
}
