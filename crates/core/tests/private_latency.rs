//! The Phase 9 latency budget for source-scale inspection.
//!
//! This test has its own test binary on purpose. Cargo runs test binaries one after another,
//! so the wall-clock budget is measured without the other private tests competing for the CPU
//! (in `private_pipeline` it took 1.1 s alone but went past 2 s when sharing the CPU).
//! Keep other tests out of this file.

use std::error::Error;
use std::path::Path;

use rohditor_core::{CancellationToken, CpuPipeline, RenderOptions};
use rohditor_edit::{EditRecipe, RenderingProfileSelection};
use rohditor_raw::{RawDecoder, RawlerDecoder};

const PHASE_9_PREVIEW_PEAK_LIMIT_BYTES: usize = 600 * 1_024 * 1_024;

#[test]
#[ignore = "requires the ignored Sony ARW corpus in testdata/private"]
fn source_scale_inspection_meets_phase_9_latency_and_memory_budgets() -> Result<(), Box<dyn Error>>
{
    let sample = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../testdata/private/DSC00851.ARW");
    let frame = RawlerDecoder::default().decode(&sample)?;
    let mut recipe = EditRecipe::default();
    recipe.rendering.profile = RenderingProfileSelection::NEUTRAL;
    let result = CpuPipeline::default().render_source_scale_preview(
        &frame,
        &recipe,
        RenderOptions::default(),
        &CancellationToken::new(),
    )?;
    assert_eq!(
        (result.image.width(), result.image.height()),
        (6_000, 4_000)
    );
    assert!(
        result.timings.total.as_secs_f64() < 2.0,
        "source-scale development took {:.3} s",
        result.timings.total.as_secs_f64()
    );
    assert!(
        result.memory.estimated_peak_bytes < PHASE_9_PREVIEW_PEAK_LIMIT_BYTES,
        "source-scale peak was {} MiB",
        result.memory.estimated_peak_bytes.div_ceil(1024 * 1024)
    );
    println!(
        "source-scale MHC: {:.1} ms, {} MiB peak",
        result.timings.total.as_secs_f64() * 1_000.0,
        result.memory.estimated_peak_bytes.div_ceil(1024 * 1024)
    );
    Ok(())
}
