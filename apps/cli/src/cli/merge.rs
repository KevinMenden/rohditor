//! `merge`: combine several photos of the same scene into one new DNG.

use std::path::{Path, PathBuf};
use std::time::Instant;

use anyhow::{Context, Result, bail};
use clap::{Args, ValueEnum};
use rohditor_core::{paths_refer_to_same_file, write_dng_file};
use rohditor_engine::merge_photos::{BurstFiles, MergeStep, merged_path, middle_exposure};
use rohditor_image::baseline_gain;
use rohditor_merge::MergeStrength;
use rohditor_raw::{RawDecoder as _, RawlerDecoder};

use super::inputs::resolve_inputs;
use super::output::write_stdout;

/// Merge several photos of the same scene into one new DNG, which opens and edits like any other
/// photo. The photos themselves are never changed.
///
/// The photos must come from the same camera and have the same size. One of them is the base
/// photo: the others are aligned to it, and what moved is left as it shows it.
#[derive(Debug, Clone, Args)]
pub(super) struct MergeArguments {
    /// RAW files, folders or glob patterns. At least two photos.
    #[arg(value_name = "PHOTO", required = true)]
    photos: Vec<PathBuf>,

    /// The DNG to write (default: `<base photo>-merged.dng` beside the base photo).
    #[arg(short, long, value_name = "FILE")]
    output: Option<PathBuf>,

    /// What the photos are merged for.
    #[arg(long, value_enum, default_value_t = MergeMode::LessNoise)]
    mode: MergeMode,

    /// The base photo, one of the photos given (default: the sharpest, or for hdr the one in
    /// the middle of the exposures).
    #[arg(long, value_name = "PHOTO")]
    base: Option<PathBuf>,

    /// How readily the photos are averaged, from 0 to 1. More leaves less noise, and lets more
    /// of what moved shine through (default: 0.5). Only for less-noise.
    #[arg(long, value_parser = parse_strength)]
    strength: Option<f32>,

    /// Replace an existing output file.
    #[arg(long)]
    force: bool,
}

#[derive(Debug, Clone, Copy, ValueEnum)]
enum MergeMode {
    /// Average photos of the same exposure.
    LessNoise,
    /// Combine photos of different exposures into one with both their highlights and their
    /// shadows. It opens as bright as the base photo: lower its exposure to see the highlights.
    Hdr,
}

fn parse_strength(value: &str) -> Result<f32, String> {
    match value.parse::<f32>() {
        Ok(strength) if (0.0..=1.0).contains(&strength) => Ok(strength),
        _ => Err("expected a number from 0 to 1".to_owned()),
    }
}

pub(super) fn merge(arguments: &MergeArguments) -> Result<()> {
    if arguments.strength.is_some() && matches!(arguments.mode, MergeMode::Hdr) {
        bail!("--strength only works with --mode less-noise");
    }
    let photos = resolve_inputs(&arguments.photos, false)?;
    let chosen = arguments
        .base
        .as_deref()
        .map(|base| position_of(base, &photos))
        .transpose()?;
    // Everything that can be refused is refused before the slow part.
    if let Some(output) = &arguments.output {
        check_output(output, &photos, arguments.force)?;
    }
    let decoder = RawlerDecoder::default();
    let burst = BurstFiles {
        decoder: &decoder,
        photos: &photos,
        is_cancelled: &|| false,
    };
    // The photos of a bracket, the darkest first.
    let order = match arguments.mode {
        MergeMode::LessNoise => {
            burst.check(chosen.unwrap_or(0))?;
            Vec::new()
        }
        MergeMode::Hdr => burst.check_bracket(chosen.unwrap_or(0))?,
    };

    let base = match (chosen, arguments.mode) {
        (Some(base), _) => base,
        (None, MergeMode::LessNoise) => burst.sharpest(&mut report)?,
        (None, MergeMode::Hdr) => middle_exposure(&order),
    };
    let output = match &arguments.output {
        Some(output) => output.clone(),
        None => {
            let output = merged_path(&photos[base]);
            check_output(&output, &photos, arguments.force)?;
            output
        }
    };
    eprintln!("Base photo: {}", photos[base].display());

    let started = Instant::now();
    let merged = match arguments.mode {
        MergeMode::LessNoise => {
            let strength =
                (arguments.strength).map_or_else(MergeStrength::default, MergeStrength::new);
            burst.merge(base, strength, &mut report)?
        }
        MergeMode::Hdr => burst.merge_hdr(base, &order, &mut report)?,
    };
    // The merged photo shows the base's moment, so the base's preview stands for it.
    let preview = decoder
        .embedded_preview(&photos[base])
        .with_context(|| format!("could not read the preview of {}", photos[base].display()))?;
    write_dng_file(&output, &merged, preview.as_ref(), arguments.force)?;
    write_stdout(&format!(
        "Merged {} photos into {} in {:.1} s",
        photos.len(),
        output.display(),
        started.elapsed().as_secs_f64()
    ))?;
    if matches!(arguments.mode, MergeMode::Hdr) {
        // The base photo may have a baseline exposure of its own.
        let own = decoder.probe(&photos[base])?.baseline_exposure;
        let stops = (baseline_gain(merged.info.baseline_exposure) / baseline_gain(own)).log2();
        // None with the darkest photo as the base, the default for two.
        if stops >= 0.05 {
            write_stdout(&format!(
                "It has {stops:.1} stops more highlights than the base photo. Lower its exposure to see them"
            ))?;
        }
    }
    Ok(())
}

fn report(step: MergeStep) {
    match step {
        MergeStep::MeasuringSharpness { number, total } => {
            eprintln!("[{number}/{total}] measuring the sharpness");
        }
        MergeStep::Merging { number, total } => eprintln!("[{number}/{total}] merging"),
        // Announced by the result.
        MergeStep::Saving => {}
    }
}

/// The place of `base` among `photos`, however its path is spelled.
fn position_of(base: &Path, photos: &[PathBuf]) -> Result<usize> {
    for (index, photo) in photos.iter().enumerate() {
        if paths_refer_to_same_file(photo, base)? {
            return Ok(index);
        }
    }
    bail!(
        "the base photo {} is not one of the photos to merge",
        base.display()
    )
}

fn check_output(output: &Path, photos: &[PathBuf], force: bool) -> Result<()> {
    if !output
        .extension()
        .is_some_and(|extension| extension.eq_ignore_ascii_case("dng"))
    {
        bail!(
            "the output {} must have the .dng extension",
            output.display()
        );
    }
    for photo in photos {
        if paths_refer_to_same_file(photo, output)? {
            bail!("refusing to replace {}, a photo to merge", photo.display());
        }
    }
    if output.exists() && !force {
        bail!(
            "{} already exists; use --force to replace it or --output for another name",
            output.display()
        );
    }
    Ok(())
}
