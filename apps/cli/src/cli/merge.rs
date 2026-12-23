//! `merge`: combine several photos of the same scene into one new DNG.

use std::path::{Path, PathBuf};
use std::time::Instant;

use anyhow::{Context, Result, bail};
use clap::{Args, ValueEnum};
use rohditor_core::{paths_refer_to_same_file, write_dng_file};
use rohditor_merge::{BurstMerge, MergeStrength, check_compatible, sharpness};
use rohditor_raw::{RawDecoder, RawFrame, RawlerDecoder};

use super::inputs::resolve_inputs;
use super::output::write_stdout;

/// Merge several photos of the same scene into one new DNG, which opens and edits like any other
/// photo. The photos themselves are never changed.
///
/// The photos must come from the same camera, with the same size and exposure. One of them is
/// the base photo: the others are aligned to it, and what moved is left as it shows it.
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

    /// The base photo, one of the photos given (default: the sharpest).
    #[arg(long, value_name = "PHOTO")]
    base: Option<PathBuf>,

    /// How readily the photos are averaged, from 0 to 1. More leaves less noise, and lets more
    /// of what moved shine through.
    #[arg(long, default_value_t = 0.5, value_parser = parse_strength)]
    strength: f32,

    /// Replace an existing output file.
    #[arg(long)]
    force: bool,
}

#[derive(Debug, Clone, Copy, ValueEnum)]
enum MergeMode {
    /// Average photos of the same exposure.
    LessNoise,
}

fn parse_strength(value: &str) -> Result<f32, String> {
    match value.parse::<f32>() {
        Ok(strength) if (0.0..=1.0).contains(&strength) => Ok(strength),
        _ => Err("expected a number from 0 to 1".to_owned()),
    }
}

pub(super) fn merge(arguments: &MergeArguments) -> Result<()> {
    let photos = resolve_inputs(&arguments.photos, false)?;
    if photos.len() < 2 {
        bail!("merging needs at least two different photos");
    }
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
    check_photos(&decoder, &photos, chosen.unwrap_or(0))?;

    let base = match chosen {
        Some(base) => base,
        None => sharpest(&decoder, &photos)?,
    };
    let output = match &arguments.output {
        Some(output) => output.clone(),
        None => {
            let output = default_output(&photos[base])?;
            check_output(&output, &photos, arguments.force)?;
            output
        }
    };
    eprintln!("Base photo: {}", photos[base].display());

    let started = Instant::now();
    let merged = match arguments.mode {
        MergeMode::LessNoise => merge_for_less_noise(
            &decoder,
            &photos,
            base,
            MergeStrength::new(arguments.strength),
        )?,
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
    ))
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

/// `<name>-merged.dng` beside the base photo.
fn default_output(base: &Path) -> Result<PathBuf> {
    let name = base
        .file_stem()
        .with_context(|| format!("{} has no file name", base.display()))?;
    let mut name = name.to_owned();
    name.push("-merged.dng");
    Ok(base.with_file_name(name))
}

/// Compares every photo with the one at `reference` by its metadata alone.
fn check_photos(decoder: &RawlerDecoder, photos: &[PathBuf], reference: usize) -> Result<()> {
    let probe = |photo: &Path| {
        decoder
            .probe(photo)
            .with_context(|| format!("could not read {}", photo.display()))
    };
    let expected = probe(&photos[reference])?;
    for photo in photos {
        if let Err(mismatch) = check_compatible(&expected, &probe(photo)?) {
            bail!(
                "{} cannot be merged with {}: {mismatch}",
                photo.display(),
                photos[reference].display()
            );
        }
    }
    Ok(())
}

fn decode(decoder: &RawlerDecoder, photo: &Path) -> Result<RawFrame> {
    decoder
        .decode(photo)
        .with_context(|| format!("could not decode {}", photo.display()))
}

/// The sharpest of `photos`, the first one if several are equally sharp. Photos are decoded one
/// at a time and again for the merge, so a long burst does not have to fit in memory.
fn sharpest(decoder: &RawlerDecoder, photos: &[PathBuf]) -> Result<usize> {
    let mut best = (0, f64::NEG_INFINITY);
    for (index, photo) in photos.iter().enumerate() {
        eprintln!(
            "[{}/{}] measuring the sharpness of {}",
            index + 1,
            photos.len(),
            photo.display()
        );
        let score = sharpness(&decode(decoder, photo)?, &|| false)
            .with_context(|| photo.display().to_string())?;
        if score > best.1 {
            best = (index, score);
        }
    }
    Ok(best.0)
}

fn merge_for_less_noise(
    decoder: &RawlerDecoder,
    photos: &[PathBuf],
    base: usize,
    strength: MergeStrength,
) -> Result<RawFrame> {
    let frame = decode(decoder, &photos[base])?;
    let mut burst = BurstMerge::new(frame, strength, &|| false)
        .with_context(|| photos[base].display().to_string())?;
    let others = photos
        .iter()
        .enumerate()
        .filter(|(index, _)| *index != base);
    for (done, (_, photo)) in others.enumerate() {
        eprintln!(
            "[{}/{}] merging {}",
            done + 1,
            photos.len() - 1,
            photo.display()
        );
        burst
            .add(&decode(decoder, photo)?, &|| false)
            .with_context(|| photo.display().to_string())?;
    }
    Ok(burst.finish(&|| false)?)
}
