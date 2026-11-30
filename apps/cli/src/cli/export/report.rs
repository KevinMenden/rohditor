//! What `export` says about each photo and about the batch.

use std::io::Write;
use std::path::Path;

use rohditor_engine::batch_export::{
    BatchSummary, FileOutcome, FileReport, Processor, RecipeOrigin,
};

/// One line for a photo that has been dealt with. `number` counts from 1.
pub(super) fn describe_file(number: usize, total: usize, file: &FileReport) -> String {
    let source = file_name(&file.source);
    let line = match &file.outcome {
        FileOutcome::Exported {
            destination,
            recipe,
            processor,
            elapsed,
            ..
        } => format!(
            "exported {source} -> {} ({}, {}, {:.1} s)",
            destination.display(),
            recipe_label(*recipe),
            processor_label(processor),
            elapsed.as_secs_f64()
        ),
        FileOutcome::SkippedExisting { destination } => {
            format!("skipped {source}: {} already exists", destination.display())
        }
        FileOutcome::Failed { reason } => format!("FAILED {source}: {reason}"),
        FileOutcome::Cancelled => format!("cancelled {source}"),
    };
    format!("[{number}/{total}] {line}")
}

/// The totals, then every failure again so it is not lost in a long log.
pub(super) fn write_summary(out: &mut dyn Write, summary: &BatchSummary) -> std::io::Result<()> {
    writeln!(
        out,
        "Exported {}, skipped {}, failed {} of {} files.",
        summary.exported(),
        summary.skipped(),
        summary.failed(),
        summary.total
    )?;
    for file in &summary.files {
        if let FileOutcome::Failed { reason } = &file.outcome {
            writeln!(out, "  failed: {}: {reason}", file.source.display())?;
        }
    }
    Ok(())
}

fn file_name(path: &Path) -> String {
    path.file_name()
        .unwrap_or(path.as_os_str())
        .to_string_lossy()
        .into_owned()
}

const fn recipe_label(origin: RecipeOrigin) -> &'static str {
    match origin {
        RecipeOrigin::Saved => "saved recipe",
        RecipeOrigin::Default => "default recipe",
        RecipeOrigin::Fixed => "--recipe",
    }
}

fn processor_label(processor: &Processor) -> String {
    match processor {
        Processor::Gpu => "GPU".to_owned(),
        Processor::Cpu { gpu_error: None } => "CPU".to_owned(),
        Processor::Cpu {
            gpu_error: Some(error),
        } => format!("CPU, GPU unavailable: {error}"),
    }
}
