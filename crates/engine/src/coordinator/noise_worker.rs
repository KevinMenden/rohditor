//! Noise estimation on its own thread. Profiling needs a full-resolution
//! demosaic, so it must never delay interactive previews.
use super::*;
use rohditor_core::{NoiseProfile, estimate_noise_profile, noise_estimate_options};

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
}

pub(super) fn start(
    pipeline: CpuPipeline,
    sink: EventSink<WorkerEvent>,
) -> Option<mpsc::Sender<Box<NoiseProfileJob>>> {
    let (requests, receiver) = mpsc::channel::<Box<NoiseProfileJob>>();
    let worker = thread::Builder::new()
        .name("rohditor-noise-worker".to_owned())
        .spawn(move || {
            while let Ok(first) = receiver.recv() {
                let job = newest(first, &receiver);
                let document_id = job.document_id;
                let result = catch_unwind(AssertUnwindSafe(|| estimate(&job, &pipeline)))
                    .unwrap_or_else(|payload| {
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
        });
    match worker {
        Ok(_) => Some(requests),
        Err(error) => {
            tracing::warn!(%error, "could not start noise worker");
            None
        }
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

/// Skip jobs that queued up behind `first`, keeping the newest. A frontend shows
/// one document at a time and ignores profiles of any other, so a job that a
/// later one has overtaken (the user moved on to another photo) would cost a
/// full-resolution demosaic for a result nobody uses.
fn newest<T>(first: T, receiver: &mpsc::Receiver<T>) -> T {
    receiver.try_iter().last().unwrap_or(first)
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
    fn only_the_newest_queued_job_runs() {
        let (sender, receiver) = mpsc::channel();
        for job in [2, 3, 4] {
            sender.send(job).expect("queue job");
        }
        assert_eq!(newest(1, &receiver), 4);
        assert!(receiver.try_recv().is_err(), "the queue is drained");
    }

    #[test]
    fn a_lone_job_runs_as_is() {
        let (_sender, receiver) = mpsc::channel();
        assert_eq!(newest(1, &receiver), 1);
    }
}
