//! Noise estimation on its own thread. Profiling needs a full-resolution
//! demosaic, so it must never delay interactive previews.
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::thread;

use rohditor_core::{NoiseProfile, RenderOptions, estimate_noise_profile, noise_estimate_options};
use rohditor_edit::EditRecipe;
use rohditor_raw::RawFrame;

use super::*;
use crate::noise_cache::NoiseCacheEntry;

/// Everything the estimate needs; the frame is shared, not copied.
#[derive(Debug)]
pub struct NoiseProfileJob {
    pub(super) document_id: u64,
    pub(super) frame: Arc<RawFrame>,
    /// Demosaic and output options the photo is developed with, so the estimate
    /// sees the same reconstruction the noise filters will.
    pub(super) render_options: RenderOptions,
    /// Where the estimate is stored for the next open, if the photo can be cached.
    pub(super) cache: Option<NoiseCacheEntry>,
    /// A full-resolution demosaic is not spent on a photo that was closed meanwhile.
    pub(super) liveness: range_jobs::Liveness,
}

pub(super) fn start(
    pipeline: CpuPipeline,
    sink: EventSink<WorkerEvent>,
) -> Option<mpsc::Sender<Box<NoiseProfileJob>>> {
    let (requests, receiver) = mpsc::channel::<Box<NoiseProfileJob>>();
    let worker = thread::Builder::new()
        .name("rohditor-noise-worker".to_owned())
        .spawn(move || run(&receiver, &pipeline, &sink));
    match worker {
        Ok(_) => Some(requests),
        Err(error) => {
            tracing::warn!(%error, "could not start noise worker");
            None
        }
    }
}

/// Estimate the waiting jobs in order. Several documents can be waiting at once: the open photo
/// and the candidate it is compared with.
fn run(
    receiver: &mpsc::Receiver<Box<NoiseProfileJob>>,
    pipeline: &CpuPipeline,
    sink: &EventSink<WorkerEvent>,
) {
    while let Ok(job) = receiver.recv() {
        if job.liveness.is_stale() {
            continue;
        }
        let document_id = job.document_id;
        let result =
            catch_unwind(AssertUnwindSafe(|| estimate(&job, pipeline))).unwrap_or_else(|payload| {
                Err(format!(
                    "Noise estimate failed: {}",
                    panic_message(payload.as_ref())
                ))
            });
        sink.send(WorkerEvent::NoiseProfileReady {
            document_id,
            result,
        });
    }
}

/// Hand `job` to the noise worker, or report at once that it is unavailable.
pub(super) fn submit(
    worker: &Option<mpsc::Sender<Box<NoiseProfileJob>>>,
    job: Box<NoiseProfileJob>,
    sink: &EventSink<WorkerEvent>,
) {
    let document_id = job.document_id;
    if !worker
        .as_ref()
        .is_some_and(|worker| worker.send(job).is_ok())
    {
        sink.send(WorkerEvent::NoiseProfileReady {
            document_id,
            result: Err("The noise worker is unavailable".to_owned()),
        });
    }
}

/// `Ok(None)`: the frame is too small to profile. A result is also stored in the job's cache
/// entry; a failure is not, so it is tried again on the next open.
fn estimate(job: &NoiseProfileJob, pipeline: &CpuPipeline) -> Result<Option<NoiseProfile>, String> {
    let render_options = noise_estimate_options(job.render_options);
    let profile =
        estimate_noise_profile(pipeline, &job.frame, &EditRecipe::default(), render_options)
            .map_err(|error| error.to_string())?;
    if let Some(cache) = &job.cache {
        cache.store(profile.as_ref());
    }
    Ok(profile)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn waiting_jobs_run_in_order_except_those_of_closed_documents() {
        let documents = range_jobs::RangeJobControl::default();
        let (requests, receiver) = mpsc::channel();
        // Such as an open photo, one that was left, and the candidate it is compared with.
        for document_id in [1, 2, 3] {
            let job = NoiseProfileJob {
                document_id,
                frame: Arc::new(crate::coordinator::fake_frame()),
                render_options: RenderOptions::default(),
                cache: None,
                liveness: documents.sample(document_id),
            };
            requests.send(Box::new(job)).expect("queue job");
        }
        documents.cancel_document(2);
        drop(requests);

        let (events, results) = mpsc::channel();
        let sink = EventSink::new(events, crate::wake::noop());
        run(&receiver, &CpuPipeline::default(), &sink);
        drop(sink);
        let estimated: Vec<_> = results
            .iter()
            .map(|event| match event {
                WorkerEvent::NoiseProfileReady { document_id, .. } => document_id,
                _ => panic!("the noise worker only reports estimates"),
            })
            .collect();
        assert_eq!(estimated, [1, 3]);
    }
}
