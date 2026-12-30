//! White balance from a spot of the photo, or from the whole of it.

use std::sync::Arc;

use rohditor_core::{CancellationToken, CpuPipeline, PluginSet, PreviewOptions};
use rohditor_edit::EditRecipe;
use rohditor_raw::RawFrame;

use super::preview_job::ensure_preview_reconstruction;
use super::{Development, PreviewBackend, PreviewJob, PreviewResolution, WorkerEvent};
use crate::document::PreviewTicket;
use crate::preview_cache::{PreviewCache, PreviewCacheKeys};
use crate::wake::EventSink;

#[derive(Debug)]
pub struct WhiteBalanceSampleJob {
    pub(super) ticket: PreviewTicket,
    pub(super) frame: Arc<RawFrame>,
    pub(super) recipe: EditRecipe,
    /// Where the photo is sampled, `0..1` over the image as shown; `None` estimates the
    /// scene's neutral from the whole photo (auto white balance).
    pub(super) coordinate: Option<(f64, f64)>,
    pub(super) options: PreviewOptions,
}

pub(super) fn process_white_balance_sample(
    job: WhiteBalanceSampleJob,
    sink: &EventSink<WorkerEvent>,
    pipeline: &CpuPipeline,
    preview_cache: &mut PreviewCache,
) {
    let result = sample_white_balance_patch(&job, pipeline, preview_cache);
    let event = match result {
        Ok(sample) => WorkerEvent::WhiteBalanceSampleReady {
            ticket: job.ticket,
            sample,
        },
        Err(message) => WorkerEvent::WhiteBalanceSampleFailed {
            ticket: job.ticket,
            message,
        },
    };
    sink.send(event);
}

pub(super) fn sample_white_balance_patch(
    job: &WhiteBalanceSampleJob,
    pipeline: &CpuPipeline,
    preview_cache: &mut PreviewCache,
) -> Result<[f32; 3], String> {
    job.recipe
        .validate()
        .map_err(|error| format!("The current edit recipe is invalid: {error}"))?;

    let keys = PreviewCacheKeys::new_for_pipeline(
        job.ticket.document_id,
        &job.frame,
        &job.recipe,
        job.options,
        pipeline,
    );
    let cache_hits = preview_cache.prepare(&keys, &job.frame);
    let preview_job = PreviewJob {
        ticket: job.ticket,
        photo_id: job.ticket.document_id,
        development: Development::Edit,
        frame: Arc::clone(&job.frame),
        recipe: job.recipe.clone(),
        options: job.options,
        plugins: PluginSet::default(),
        backend: PreviewBackend::Cpu,
        resolution: PreviewResolution::Fit,
    };
    let cancellation = CancellationToken::new();
    ensure_preview_reconstruction(
        &preview_job,
        job.options,
        &keys,
        cache_hits,
        &cancellation,
        pipeline,
        preview_cache,
    )
    .map_err(|error| format!("Could not prepare the white-balance sample: {error}"))?;
    let reconstructed = preview_cache.reconstructed(&keys).ok_or_else(|| {
        "The reconstructed preview was unavailable for white-balance sampling".to_owned()
    })?;

    match job.coordinate {
        Some(coordinate) => {
            sample_camera_native_patch(reconstructed, &job.recipe.geometry, coordinate)
        }
        None => rohditor_core::auto_white_balance_sample(
            reconstructed.image(),
            reconstructed.as_shot_white_balance(),
        )
        .ok_or_else(|| {
            "Could not find a neutral in this photo: too little of it is unclipped, not black and not strongly colored"
                .to_owned()
        }),
    }
}

/// The median camera color around a position `0..1` over the image as shown. Lens
/// corrections are not followed.
pub(super) fn sample_camera_native_patch(
    reconstructed: &rohditor_core::ReconstructedPreview,
    geometry: &rohditor_edit::GeometryAdjustments,
    coordinate: (f64, f64),
) -> Result<[f32; 3], String> {
    let image = reconstructed.image();
    let (columns, rows) = rohditor_core::developed_patch(
        (image.width(), image.height()),
        reconstructed.source_orientation(),
        geometry,
        coordinate,
    )
    .ok_or_else(|| "The white-balance sample is outside the photo".to_owned())?;
    let mut samples = [Vec::new(), Vec::new(), Vec::new()];

    for row in rows {
        for column in columns.clone() {
            let Some(pixel) = image.pixel(column, row) else {
                continue;
            };
            if pixel
                .iter()
                .all(|value| value.is_finite() && *value > 1.0e-5 && *value < 1.0)
            {
                for (channel, value) in samples.iter_mut().zip(pixel.iter().copied()) {
                    channel.push(value);
                }
            }
        }
    }

    if samples[0].len() < 5 {
        return Err(
            "Could not find enough unclipped, non-black pixels in that white-balance patch"
                .to_owned(),
        );
    }
    let mut median = [0.0; 3];
    for (channel, values) in samples.iter_mut().enumerate() {
        values.sort_by(f32::total_cmp);
        let middle = values.len() / 2;
        median[channel] = if values.len() % 2 == 0 {
            (values[middle - 1] + values[middle]) * 0.5
        } else {
            values[middle]
        };
        let spread = (values[values.len() - 1] - values[0]) / median[channel];
        if !median[channel].is_finite() || spread > 0.75 {
            return Err(
                "That white-balance patch is too varied; choose a larger neutral area".to_owned(),
            );
        }
    }
    Ok(median)
}
