//! Worker job behind the tone targeting tool: the tone under the pointer.

use std::sync::Arc;

use rohditor_core::{
    CancellationToken, CpuPipeline, PreviewOptions, sample_curve_input, sample_light_input,
};
use rohditor_edit::EditRecipe;
use rohditor_raw::RawFrame;

use super::range_jobs::with_base;
use crate::document::PreviewTicket;
use crate::preview_cache::PreviewCache;
use crate::tools::ToneTarget;

#[derive(Debug)]
pub struct ToneSampleJob {
    pub(super) ticket: PreviewTicket,
    pub(super) frame: Arc<RawFrame>,
    pub(super) recipe: EditRecipe,
    /// Position `0..1` over the image as shown.
    pub(super) position: (f64, f64),
    /// Which axis the tone is read on.
    pub(super) target: ToneTarget,
    pub(super) options: PreviewOptions,
}

/// The tone at the job's position, on the input axis of its target: the tone curve's, or the
/// Light sliders'.
pub(super) fn tone_input(
    job: &ToneSampleJob,
    pipeline: &CpuPipeline,
    preview_cache: &mut PreviewCache,
) -> Result<f32, String> {
    with_base(
        job.ticket,
        &job.frame,
        &job.recipe,
        job.options,
        &CancellationToken::new(),
        pipeline,
        preview_cache,
        |base| {
            let sample = match job.target {
                ToneTarget::Curve => sample_curve_input,
                ToneTarget::Sliders => sample_light_input,
            };
            sample(
                base.image(),
                base.source_orientation(),
                &job.recipe,
                job.position,
            )
            .ok_or_else(|| "There is no tone to sample there".to_owned())
        },
    )
}
